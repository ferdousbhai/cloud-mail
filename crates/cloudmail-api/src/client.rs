use serde::Serialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::config::Config;
use crate::error::{Error, ErrorKind, Result};
use crate::http::{HttpClient, HttpResponse};
use crate::search::SearchQuery;
use crate::types::*;

const MAX_BODY: u64 = 64 * 1024 * 1024;
/// The worker's per-request page cap (`MAX_PAGE_LIMIT` in worker/src/api.ts).
const WORKER_MAX_PAGE: u32 = 200;

#[derive(Debug, Clone, Default)]
pub struct ThreadQuery {
    /// inbox, archive, screener, sent, blocked or all
    pub folder: String,
    pub q: Option<String>,
    pub before: Option<i64>,
    pub since: Option<i64>,
    pub limit: u32,
    /// Only unread threads (filtered by the worker, so paging is correct).
    pub unread: bool,
}

struct ClientInner {
    base: String,
    auth_header: String,
    http: HttpClient,
    boot_unsupported: AtomicBool,
}

#[derive(Clone)]
pub struct Client {
    inner: Arc<ClientInner>,
}

#[derive(serde::Deserialize)]
struct SettingsEnvelope {
    settings: Settings,
}

struct Raw {
    bytes: Vec<u8>,
    content_type: Option<String>,
    disposition: Option<String>,
}

fn http_client() -> HttpClient {
    HttpClient::new(Duration::from_secs(60))
}

impl Client {
    pub fn new(config: &Config) -> Self {
        Self {
            inner: Arc::new(ClientInner {
                base: config.api_url.trim_end_matches('/').to_string(),
                auth_header: format!("Bearer {}", config.api_token),
                http: http_client(),
                boot_unsupported: AtomicBool::new(false),
            }),
        }
    }

    /// Trades a one-time invite code for an API token of this machine's own (the one call without a
    /// token); the user's other machines keep theirs.
    pub fn connect(api_url: &str, code: &str) -> Result<Connected> {
        let url = format!("{}/api/connect", api_url.trim_end_matches('/'));
        let body = serde_json::to_vec(&serde_json::json!({
            "code": code,
            "machine": crate::config::machine_name()
        }))
        .map_err(|e| Error::new(ErrorKind::Decode, format!("encode request: {e}")))?;
        let resp = http_client().request(
            "POST",
            &url,
            &[("content-type", "application/json")],
            Some(&body),
            MAX_BODY,
        );
        Self::decode(Self::finish(resp)?)
    }

    pub fn base_url(&self) -> &str {
        &self.inner.base
    }

    fn url(&self, path: &str) -> String {
        let mut out = String::with_capacity(self.inner.base.len() + path.len());
        out.push_str(&self.inner.base);
        out.push_str(path);
        out
    }

    pub(crate) fn auth(&self) -> &str {
        &self.inner.auth_header
    }

    fn finish(resp: std::io::Result<HttpResponse>) -> Result<Raw> {
        let resp = resp.map_err(|e| Error::new(ErrorKind::Network, e.to_string()))?;
        let status = resp.status;
        let content_type = resp.header("content-type").map(str::to_string);
        let disposition = resp.header("content-disposition").map(str::to_string);
        let ok = resp.is_success();
        let bytes = resp.body;
        if ok {
            return Ok(Raw {
                bytes,
                content_type,
                disposition,
            });
        }
        #[derive(serde::Deserialize)]
        struct ApiError {
            error: String,
        }
        let message = serde_json::from_slice::<ApiError>(&bytes)
            .map(|e| e.error)
            .unwrap_or_else(|_| format!("HTTP {status}"));
        let kind = match status {
            401 | 403 => ErrorKind::Unauthorized,
            404 => ErrorKind::NotFound,
            400 | 409 | 413 | 422 => ErrorKind::BadRequest,
            429 => ErrorKind::RateLimited,
            _ => ErrorKind::Api,
        };
        Err(Error::new(kind, message))
    }

    fn decode<T: DeserializeOwned>(raw: Raw) -> Result<T> {
        serde_json::from_slice(&raw.bytes).map_err(|e| Error::new(ErrorKind::Decode, format!("bad response: {e}")))
    }

    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        Self::decode(self.get_raw(path)?)
    }

    fn get_raw(&self, path: &str) -> Result<Raw> {
        Self::finish(self.inner.http.request(
            "GET",
            &self.url(path),
            &[("authorization", self.auth())],
            None,
            MAX_BODY,
        ))
    }

    fn send_json<T: DeserializeOwned>(&self, method: &str, path: &str, body: &impl Serialize) -> Result<T> {
        let encoded =
            serde_json::to_vec(body).map_err(|e| Error::new(ErrorKind::Decode, format!("encode request: {e}")))?;
        Self::decode(Self::finish(self.inner.http.request(
            method,
            &self.url(path),
            &[("authorization", self.auth()), ("content-type", "application/json")],
            Some(&encoded),
            MAX_BODY,
        ))?)
    }

    fn post<T: DeserializeOwned>(&self, path: &str, body: &impl Serialize) -> Result<T> {
        self.send_json("POST", path, body)
    }

    fn put<T: DeserializeOwned>(&self, path: &str, body: &impl Serialize) -> Result<T> {
        self.send_json("PUT", path, body)
    }

    fn patch<T: DeserializeOwned>(&self, path: &str, body: &impl Serialize) -> Result<T> {
        self.send_json("PATCH", path, body)
    }

    fn delete_raw(&self, path: &str) -> Result<Raw> {
        Self::finish(self.inner.http.request(
            "DELETE",
            &self.url(path),
            &[("authorization", self.auth())],
            None,
            MAX_BODY,
        ))
    }

    fn delete(&self, path: &str) -> Result<()> {
        self.delete_raw(path).map(drop)
    }

    fn enc(s: &str) -> String {
        crate::text::percent_encode(s)
    }

    pub fn counts(&self) -> Result<Counts> {
        self.get("/api/counts")
    }

    /// Tries the single-request `/api/boot` endpoint; returns `Ok(None)` when talking to an older Worker (404).
    pub fn boot_try(&self, folder: &str, limit: u32, unread: bool) -> Result<Option<Boot>> {
        if self.inner.boot_unsupported.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let folder = if folder.is_empty() { "inbox" } else { folder };
        let limit = limit.clamp(1, WORKER_MAX_PAGE);
        let mut path = String::with_capacity(64);
        path.push_str("/api/boot?folder=");
        crate::text::percent_encode_into(folder, &mut path);
        let _ = write!(path, "&limit={limit}");
        if unread {
            path.push_str("&unread=1");
        }
        match self.get::<Boot>(&path) {
            Ok(mut b) => {
                if unread {
                    b.threads.retain(|t| t.unread);
                }
                Ok(Some(b))
            }
            Err(e) if e.kind == ErrorKind::NotFound => {
                self.inner.boot_unsupported.store(true, Ordering::Relaxed);
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    /// Fetches startup/sync data (`user`, `identities`, `counts`, `labels`, `screener`, `threads`) in one
    /// `/api/boot` request, falling back in parallel to the legacy endpoints on older Workers.
    pub fn boot(&self, folder: &str, limit: u32, unread: bool) -> Result<Boot> {
        if let Some(boot) = self.boot_try(folder, limit, unread)? {
            return Ok(boot);
        }
        let folder = if folder.is_empty() { "inbox" } else { folder };
        let panic_err = || Error::new(ErrorKind::Network, "worker thread panicked");
        std::thread::scope(|s| {
            let me = s.spawn(|| self.me().ok());
            let ids = s.spawn(|| self.identities());
            let counts = s.spawn(|| self.counts());
            let labels = s.spawn(|| self.labels().ok().unwrap_or_default());
            let screener = s.spawn(|| self.screener());
            let threads = self.list_threads(&ThreadQuery {
                folder: folder.to_string(),
                limit,
                unread,
                ..Default::default()
            });
            let mut threads = threads?;
            if unread {
                threads.retain(|t| t.unread);
            }
            let counts = counts.join().unwrap_or_else(|_| Err(panic_err()))?;
            let screener = screener.join().unwrap_or_else(|_| Err(panic_err()))?;
            let ids = ids.join().unwrap_or_else(|_| Err(panic_err()))?;
            let labels = labels.join().unwrap_or_default();
            let user = me.join().ok().flatten();
            Ok(Boot {
                user,
                identities: ids.identities,
                default_identity: ids.default,
                counts,
                labels,
                screener,
                threads,
            })
        })
    }

    pub fn threads(
        &self,
        folder: &str,
        query: Option<&str>,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<ThreadSummary>> {
        self.list_threads(&ThreadQuery {
            folder: folder.to_string(),
            q: query.map(str::to_string),
            before,
            limit,
            ..Default::default()
        })
    }

    pub fn list_threads(&self, q: &ThreadQuery) -> Result<Vec<ThreadSummary>> {
        #[derive(serde::Deserialize)]
        struct Threads {
            threads: Vec<ThreadSummary>,
        }
        let folder = if q.folder.is_empty() { "inbox" } else { &q.folder };
        collect_pages(q.limit, q.before, |ask, before| {
            let mut path = String::with_capacity(64);
            path.push_str("/api/threads?folder=");
            crate::text::percent_encode_into(folder, &mut path);
            let _ = write!(path, "&limit={ask}");
            if let Some(text) = q.q.as_deref().filter(|s| !s.trim().is_empty()) {
                path.push_str("&q=");
                crate::text::percent_encode_into(text, &mut path);
            }
            if let Some(b) = before {
                let _ = write!(path, "&before={b}");
            }
            if let Some(s) = q.since {
                let _ = write!(path, "&since={s}");
            }
            if q.unread {
                path.push_str("&unread=1");
            }
            self.get::<Threads>(&path).map(|t| t.threads)
        })
    }

    /// Full-text search with refinements, everywhere but blocked. Words alone are asked for as before
    /// (`q`), which every worker answers; a refinement is a parameter of its own, and a worker from
    /// before them, which would ignore it, is told apart by not naming it among those it applied.
    pub fn search_threads(&self, q: &SearchQuery) -> Result<Vec<ThreadSummary>> {
        #[derive(serde::Deserialize)]
        struct Threads {
            threads: Vec<ThreadSummary>,
            #[serde(default)]
            refinements: Vec<String>,
        }
        let params = q.worker_params();
        collect_pages(q.limit, q.page_before, |ask, before| {
            let mut path = String::with_capacity(64);
            let _ = write!(path, "/api/threads?folder=all&limit={ask}");
            if !q.words.trim().is_empty() {
                path.push_str("&q=");
                crate::text::percent_encode_into(q.words.trim(), &mut path);
            }
            if let Some(b) = before {
                let _ = write!(path, "&before={b}");
            }
            for (name, value) in &params {
                path.push('&');
                path.push_str(name);
                path.push('=');
                crate::text::percent_encode_into(value, &mut path);
            }
            let found = self.get::<Threads>(&path)?;
            if let Some((missing, _)) = params
                .iter()
                .find(|(name, _)| !found.refinements.iter().any(|r| r == name))
            {
                let flag = match *missing {
                    "date_since" | "date_before" => "--date, --since and --before".to_string(),
                    name => format!("--{name}"),
                };
                return Err(outdated(&format!("search by {flag}")));
            }
            Ok(found.threads)
        })
    }

    pub fn thread(&self, id: &str) -> Result<ThreadDetail> {
        self.get(&format!("/api/threads/{}", Self::enc(id)))
    }

    /// Moves a thread to "inbox" or "archive".
    pub fn move_thread(&self, id: &str, folder: &str) -> Result<()> {
        self.post::<IgnoredAny>(
            &format!("/api/threads/{}/move", Self::enc(id)),
            &serde_json::json!({ "folder": folder }),
        )
        .map(drop)
    }

    pub fn set_unread(&self, id: &str, unread: bool) -> Result<()> {
        self.post::<IgnoredAny>(
            &format!("/api/threads/{}/read", Self::enc(id)),
            &serde_json::json!({ "unread": unread }),
        )
        .map(drop)
    }

    pub fn delete_thread(&self, id: &str) -> Result<()> {
        self.delete(&format!("/api/threads/{}", Self::enc(id)))
    }

    pub fn screener(&self) -> Result<Vec<PendingSender>> {
        #[derive(serde::Deserialize)]
        struct Senders {
            senders: Vec<PendingSender>,
        }
        self.get::<Senders>("/api/screener").map(|s| s.senders)
    }

    /// Screens a sender in ("approved") or out ("blocked"); returns how many threads moved.
    pub fn decide_sender(&self, email: &str, status: &str) -> Result<i64> {
        #[derive(serde::Deserialize)]
        struct Decided {
            #[serde(default)]
            moved: i64,
        }
        self.post::<Decided>(
            &format!("/api/senders/{}", Self::enc(email)),
            &serde_json::json!({ "status": status }),
        )
        .map(|d| d.moved)
    }

    pub fn senders(&self, status: &str) -> Result<Vec<Sender>> {
        #[derive(serde::Deserialize)]
        struct Senders {
            senders: Vec<Sender>,
        }
        self.get::<Senders>(&format!("/api/senders?status={}", Self::enc(status)))
            .map(|s| s.senders)
    }

    pub fn send(&self, req: &SendRequest) -> Result<SendResponse> {
        check_limit(&req.attachments)?;
        self.post("/api/send", req)
    }

    /// Drafts kept in the worker, newest first, from `cursor` (an earlier page's `next_cursor`) on: `limit` of them, or
    /// all, asked of the worker a page at a time.
    pub fn drafts(&self, cursor: Option<&str>, limit: Option<u32>) -> Result<DraftPage> {
        #[derive(serde::Deserialize)]
        struct Page {
            drafts: Vec<Listed>,
            next_cursor: Option<String>,
            next_before: Option<i64>,
        }
        /// A worker from before summaries lists each draft whole.
        #[derive(serde::Deserialize)]
        struct Listed {
            #[serde(flatten)]
            draft: DraftSummary,
            text: Option<String>,
            #[serde(default)]
            attachments: Vec<IgnoredAny>,
        }
        let wanted = limit.map_or(usize::MAX, |n| n.max(1) as usize);
        let mut all = DraftPage {
            drafts: Vec::new(),
            next_cursor: cursor.map(str::to_string),
        };
        loop {
            let ask = (wanted - all.drafts.len()).min(WORKER_MAX_PAGE as usize);
            let mut path = format!("/api/drafts?limit={ask}");
            if let Some(next) = &all.next_cursor {
                // A time alone is where a worker from before cursors begins its next page.
                let name = if next.parse::<i64>().is_ok() {
                    "before"
                } else {
                    "cursor"
                };
                let _ = write!(path, "&{name}={}", Self::enc(next));
            }
            let page = drafts_answer(self.get::<Page>(&path))?;
            all.drafts.extend(page.drafts.into_iter().map(|l| match l.text {
                Some(text) => DraftSummary {
                    snippet: crate::text::snippet(&text, 200),
                    attachment_count: l.attachments.len(),
                    ..l.draft
                },
                None => l.draft,
            }));
            all.next_cursor = page.next_cursor.or(page.next_before.map(|ms| ms.to_string()));
            if all.next_cursor.is_none() || all.drafts.len() >= wanted {
                return Ok(all);
            }
        }
    }

    pub fn draft(&self, id: &str) -> Result<Draft> {
        drafts_answer(self.get::<DraftEnvelope>(&format!("/api/drafts/{}", Self::enc(id)))).map(|d| d.draft)
    }

    /// Saves a message as a draft; unlike a message to send, it needs no recipient yet.
    pub fn create_draft(&self, req: &SendRequest) -> Result<Draft> {
        check_limit(&req.attachments)?;
        drafts_answer(self.post::<DraftEnvelope>("/api/drafts", req)).map(|d| d.draft)
    }

    pub fn update_draft(&self, id: &str, edit: &DraftEdit) -> Result<Draft> {
        check_limit(&edit.add)?;
        drafts_answer(self.patch::<DraftEnvelope>(&format!("/api/drafts/{}", Self::enc(id)), edit)).map(|d| d.draft)
    }

    /// Sends a draft as it stands; the worker then removes it.
    pub fn send_draft(&self, id: &str) -> Result<SendResponse> {
        let draft = self.draft(id)?;
        if draft.to.is_empty() && draft.cc.is_empty() && draft.bcc.is_empty() {
            return Err(Error::new(
                ErrorKind::BadRequest,
                format!("draft {id} has no recipient yet"),
            ));
        }
        let mut sent: SendResponse =
            drafts_answer(self.post(&format!("/api/drafts/{}/send", Self::enc(id)), &serde_json::json!({})))?;
        if sent.thread_id.is_none() {
            sent.thread_id = draft.thread_id;
        }
        Ok(sent)
    }

    /// A new draft forwarding a message or a whole thread: the worker quotes it under `req.draft.text` and attaches
    /// its files. Nothing is sent.
    pub fn forward_draft(&self, req: &ForwardRequest) -> Result<Draft> {
        check_limit(&req.draft.attachments)?;
        #[derive(serde::Deserialize)]
        struct Made {
            draft: Draft,
            #[serde(default)]
            forwarded: Option<serde_json::Value>,
        }
        let made = drafts_answer(self.post::<Made>("/api/drafts", req))?;
        if made.forwarded.is_none() {
            // A worker from before forwarding saved a plain draft: take it back rather than leave it lying there.
            let _ = self.delete_draft(&made.draft.id);
            return Err(outdated("forward mail"));
        }
        Ok(made.draft)
    }

    /// Stars or unstars a thread.
    pub fn star_thread(&self, id: &str, starred: bool) -> Result<()> {
        self.post::<IgnoredAny>(
            &format!("/api/threads/{}/star", Self::enc(id)),
            &serde_json::json!({ "starred": starred }),
        )
        .map(drop)
        .map_err(|e| self.labels_answer(e))
    }

    /// The user's labels, with how many threads (and unread ones) each is on.
    pub fn labels(&self) -> Result<Vec<Label>> {
        #[derive(serde::Deserialize)]
        struct Labels {
            labels: Vec<Label>,
        }
        self.get::<Labels>("/api/labels")
            .map(|l| l.labels)
            .map_err(|e| plain_not_found(e, "keep labels"))
    }

    /// A new label; the worker picks a colour when none is given.
    pub fn create_label(&self, name: &str, color: Option<&str>) -> Result<Label> {
        let mut body = serde_json::json!({ "name": name });
        if let Some(color) = color {
            body["color"] = color.into();
        }
        self.post::<LabelEnvelope>("/api/labels", &body)
            .map(|l| l.label)
            .map_err(|e| plain_not_found(e, "keep labels"))
    }

    /// Renames or recolours a label (by name or ID).
    pub fn update_label(&self, label: &str, name: Option<&str>, color: Option<&str>) -> Result<Label> {
        let mut body = serde_json::json!({});
        if let Some(name) = name {
            body["name"] = name.into();
        }
        if let Some(color) = color {
            body["color"] = color.into();
        }
        self.patch::<LabelEnvelope>(&format!("/api/labels/{}", Self::enc(label)), &body)
            .map(|l| l.label)
            .map_err(|e| self.labels_answer(e))
    }

    /// Deletes a label (by name or ID); its threads stay where they are.
    pub fn delete_label(&self, label: &str) -> Result<()> {
        self.delete(&format!("/api/labels/{}", Self::enc(label)))
            .map_err(|e| self.labels_answer(e))
    }

    /// Puts labels on a thread and takes others off (names or IDs); the labels it then has.
    pub fn label_thread(&self, id: &str, add: &[String], remove: &[String]) -> Result<Vec<Label>> {
        #[derive(serde::Deserialize)]
        struct Labels {
            labels: Vec<Label>,
        }
        self.post::<Labels>(
            &format!("/api/threads/{}/labels", Self::enc(id)),
            &serde_json::json!({ "add": add, "remove": remove }),
        )
        .map(|l| l.labels)
        .map_err(|e| self.labels_answer(e))
    }

    /// A plain "not found" from a path that a worker with labels answers otherwise: an old worker, if its
    /// `/api/labels` is not there either.
    fn labels_answer(&self, e: Error) -> Error {
        if e.kind != ErrorKind::NotFound || e.message != "not found" {
            return e;
        }
        match self.get_raw("/api/labels") {
            Err(old) if old.kind == ErrorKind::NotFound => outdated("keep stars and labels"),
            _ => e,
        }
    }

    pub fn delete_draft(&self, id: &str) -> Result<()> {
        drafts_answer(self.delete(&format!("/api/drafts/{}", Self::enc(id))))
    }

    pub fn download_attachment(&self, id: &str) -> Result<Download> {
        let raw = self.get_raw(&format!("/api/attachments/{}", Self::enc(id)))?;
        Ok(Download {
            filename: raw.disposition.as_deref().and_then(filename_from_disposition),
            content_type: raw.content_type,
            bytes: raw.bytes,
        })
    }

    /// The original .eml of a received message.
    pub fn raw_message(&self, id: &str) -> Result<Vec<u8>> {
        self.get_raw(&format!("/api/messages/{}/raw", Self::enc(id)))
            .map(|r| r.bytes)
    }

    pub fn identities(&self) -> Result<Identities> {
        self.get("/api/identities")
    }

    /// Your mailboxes, or with `all` (admin only) everyone's, each with its user.
    pub fn mailboxes(&self, all: bool) -> Result<Vec<Mailbox>> {
        #[derive(serde::Deserialize)]
        struct Mailboxes {
            mailboxes: Vec<Mailbox>,
        }
        self.get::<Mailboxes>(if all { "/api/mailboxes?all=1" } else { "/api/mailboxes" })
            .map(|m| m.mailboxes)
    }

    /// Creates or updates a mailbox.
    pub fn put_mailbox(&self, email: &str, update: &MailboxUpdate) -> Result<Mailbox> {
        self.put::<MailboxEnvelope>(&format!("/api/mailboxes/{}", Self::enc(email)), update)
            .map(|p| p.mailbox)
    }

    pub fn delete_mailbox(&self, email: &str) -> Result<()> {
        self.delete(&format!("/api/mailboxes/{}", Self::enc(email)))
    }

    /// Makes `user` a member of a mailbox too (admin): its mail comes to them as their own copy, and they may send
    /// from it. The mailbox, with its members.
    pub fn share_mailbox(&self, email: &str, user: &str) -> Result<Mailbox> {
        self.post::<MailboxEnvelope>(
            &format!("/api/mailboxes/{}/members", Self::enc(email)),
            &serde_json::json!({ "user": user }),
        )
        .map(|p| p.mailbox)
        .map_err(|e| plain_not_found(e, "share mailboxes"))
    }

    /// Takes `user` off a mailbox (admin); never its last member. The mailbox, with the members left.
    pub fn unshare_mailbox(&self, email: &str, user: &str) -> Result<Mailbox> {
        let path = format!("/api/mailboxes/{}/members/{}", Self::enc(email), Self::enc(user));
        Self::decode::<MailboxEnvelope>(self.delete_raw(&path)?)
            .map(|p| p.mailbox)
            .map_err(|e| plain_not_found(e, "share mailboxes"))
    }

    fn settings_path(user: Option<&str>) -> String {
        match user {
            Some(u) => format!("/api/settings?user={}", Self::enc(u)),
            None => "/api/settings".into(),
        }
    }

    /// Your settings, or (admin only) another user's.
    pub fn settings(&self, user: Option<&str>) -> Result<Settings> {
        self.get::<SettingsEnvelope>(&Self::settings_path(user))
            .map(|w| w.settings)
    }

    pub fn update_settings(&self, user: Option<&str>, patch: &serde_json::Value) -> Result<Settings> {
        self.patch::<SettingsEnvelope>(&Self::settings_path(user), patch)
            .map(|w| w.settings)
    }

    /// A user's settings with their sending limits, changed first as `patch` says (`send_per_hour`, `send_per_day`:
    /// a number, or null for the default); an empty patch only reads them. The admin's.
    pub fn send_limits(&self, user: &str, patch: &serde_json::Map<String, serde_json::Value>) -> Result<Settings> {
        let settings = if patch.is_empty() {
            self.settings(Some(user))?
        } else {
            self.update_settings(Some(user), &serde_json::Value::Object(patch.clone()))?
        };
        if settings.send_per_hour.is_none() || settings.send_per_day.is_none() {
            return Err(outdated("limit sending"));
        }
        Ok(settings)
    }

    /// Who this token belongs to.
    pub fn me(&self) -> Result<Me> {
        #[derive(serde::Deserialize)]
        struct Envelope {
            user: Me,
        }
        self.get::<Envelope>("/api/me").map(|e| e.user)
    }

    pub fn users(&self) -> Result<Vec<User>> {
        #[derive(serde::Deserialize)]
        struct Users {
            users: Vec<User>,
        }
        self.get::<Users>("/api/users").map(|u| u.users)
    }

    /// The machines signed in as you (not whoever holds the worker's API_TOKEN secret).
    pub fn machines(&self) -> Result<Vec<Machine>> {
        #[derive(serde::Deserialize)]
        struct Machines {
            machines: Vec<Machine>,
        }
        self.get::<Machines>("/api/machines").map(|m| m.machines)
    }

    /// A one-time link for another machine of yours: `cloudmail connect <url>` there gives it its
    /// own token, and this one keeps its own.
    pub fn add_machine(&self) -> Result<Invite> {
        #[derive(serde::Deserialize)]
        struct Created {
            invite: Invite,
        }
        self.post::<Created>("/api/machines", &serde_json::json!({}))
            .map(|c| c.invite)
    }

    /// Signs one of your machines out.
    pub fn remove_machine(&self, id: &str) -> Result<()> {
        self.delete(&format!("/api/machines/{}", Self::enc(id)))
    }

    /// The apps you let use your mail through MCP, and the address another connects to.
    pub fn mcp_clients(&self) -> Result<McpClients> {
        self.get("/api/mcp/clients")
            .map_err(|e| plain_not_found(e, "serve your mail to apps through MCP"))
    }

    /// Disconnects an app you let in through MCP: its tokens stop working at once.
    pub fn revoke_mcp_client(&self, id: &str) -> Result<()> {
        self.delete(&format!("/api/mcp/clients/{}", Self::enc(id)))
            .map_err(|e| plain_not_found(e, "serve your mail to apps through MCP"))
    }

    /// Invites someone: a new user, or an existing one given these mailboxes too and a new link
    /// (for another machine of theirs, or to let a revoked user back in).
    pub fn invite_user(&self, name: &str, mailboxes: &[String]) -> Result<(User, Invite)> {
        #[derive(serde::Deserialize)]
        struct Created {
            user: User,
            invite: Invite,
        }
        self.post::<Created>(
            "/api/users",
            &serde_json::json!({ "name": name, "mailboxes": mailboxes }),
        )
        .map(|c| (c.user, c.invite))
    }

    /// Signs a user out everywhere; `purge` also deletes their mail, decisions, settings and mailboxes.
    pub fn revoke_user(&self, name: &str, purge: bool) -> Result<()> {
        let query = if purge { "?purge=1" } else { "" };
        self.delete(&format!("/api/users/{}{query}", Self::enc(name)))
    }

    /// The Google accounts that sign in to the web client, and whose mail each opens (admin). The admin signs in
    /// with Cloudflare instead (`web_signin`).
    pub fn web_logins(&self) -> Result<Vec<WebLogin>> {
        #[derive(serde::Deserialize)]
        struct Logins {
            logins: Vec<WebLogin>,
        }
        self.get::<Logins>("/api/web/logins").map(|l| l.logins)
    }

    /// Lets the Google account `email` sign in to the web client as `user` (admin).
    pub fn allow_web_login(&self, email: &str, user: &str) -> Result<()> {
        self.put::<IgnoredAny>(
            &format!("/api/web/logins/{}", Self::enc(email)),
            &serde_json::json!({ "user": user }),
        )
        .map(drop)
    }

    /// Takes a Google sign-in given with `allow_web_login` away (admin); its browsers are signed out.
    pub fn remove_web_login(&self, email: &str) -> Result<()> {
        self.delete(&format!("/api/web/logins/{}", Self::enc(email)))
    }

    /// How the web client signs people in (admin): the admin's Cloudflare sign-in and Google's, each when set up.
    pub fn web_signin(&self) -> Result<WebSignIn> {
        self.get("/api/web/signin")
            .map_err(|e| plain_not_found(e, "sign people in to the web client itself"))
    }

    /// Changes how the web client signs people in (admin): only the fields given, `""` turning one off.
    /// `cloudflare_client_id` and `admin_cloudflare_id` go together.
    pub fn set_web_signin(&self, change: &serde_json::Value) -> Result<WebSignIn> {
        self.put("/api/web/signin", change)
            .map_err(|e| plain_not_found(e, "sign people in to the web client itself"))
    }
}

/// How the web client signs people in: the admin through an OAuth client in their Cloudflare account, as the
/// Cloudflare user `admin_id`; everyone else through a Google OAuth client, whose secret is a Worker secret.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct WebSignIn {
    pub cloudflare: Option<CloudflareSignIn>,
    pub google: Option<GoogleSignIn>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct CloudflareSignIn {
    pub client_id: String,
    pub admin_id: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct GoogleSignIn {
    pub client_id: String,
    /// Whether the Worker has the client's secret (GOOGLE_CLIENT_SECRET): without it nobody signs in with Google.
    pub secret_set: bool,
}

/// A Google account that signs in to the web client, and whose mail it opens; `source` is `google`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct WebLogin {
    pub email: String,
    pub user: String,
    pub source: String,
}

/// Pages thread requests across the worker's per-request cap (`WORKER_MAX_PAGE`) when a caller asks for more.
fn collect_pages(
    wanted: u32,
    start_before: Option<i64>,
    mut fetch: impl FnMut(u32, Option<i64>) -> Result<Vec<ThreadSummary>>,
) -> Result<Vec<ThreadSummary>> {
    let wanted = wanted.max(1);
    if wanted <= WORKER_MAX_PAGE {
        return fetch(wanted, start_before);
    }
    let mut collected = Vec::new();
    let mut seen = HashSet::new();
    let mut before = start_before;
    loop {
        let remaining = wanted - collected.len() as u32;
        let ask = remaining.min(WORKER_MAX_PAGE);
        let page = fetch(ask, before)?;
        let page_len = page.len();
        let oldest = page.last().map(|t| t.last_at);
        let mut added = 0usize;
        for t in page {
            if seen.insert(t.id.clone()) {
                collected.push(t);
                added += 1;
            }
        }
        if page_len < ask as usize || collected.len() as u32 >= wanted || added == 0 {
            break;
        }
        match (before, oldest) {
            (_, None) => break,
            (Some(prev), Some(next)) if next >= prev => break,
            (_, Some(next)) => before = Some(next),
        }
    }
    Ok(collected)
}

/// An error when the files are more than one message sent through the worker can carry.
pub fn check_limit(files: &[OutgoingAttachment]) -> Result<()> {
    crate::attach::check_limit(files, crate::attach::WORKER_LIMIT, "Cloudmail")
}

#[derive(serde::Deserialize)]
struct DraftEnvelope {
    draft: Draft,
}

#[derive(serde::Deserialize)]
struct MailboxEnvelope {
    mailbox: Mailbox,
}

#[derive(serde::Deserialize)]
struct LabelEnvelope {
    label: Label,
}

fn outdated(what: &str) -> Error {
    Error::new(
        ErrorKind::WorkerOutdated,
        format!(
            "your worker is older than this cloudmail and cannot {what}: update it with `cloudmail setup` (invited? its admin runs that)"
        ),
    )
}

/// A plain 404 "not found" where the worker would name what is missing: one from before that path.
fn plain_not_found(e: Error, what: &str) -> Error {
    if e.kind == ErrorKind::NotFound && e.message == "not found" {
        outdated(what)
    } else {
        e
    }
}

/// A worker from before drafts answers any `/api/drafts` path with a plain "not found". One that has them never
/// says that there: a draft that isn't there is "draft not found", and a reply's missing message is named.
fn drafts_answer<T>(r: Result<T>) -> Result<T> {
    r.map_err(|e| plain_not_found(e, "keep drafts"))
}

/// Extracts the filename from a Content-Disposition header (RFC 5987 `filename*` preferred).
fn filename_from_disposition(value: &str) -> Option<String> {
    // Parameters are separated by `;`, except inside a quoted value (`filename="a;b.pdf"`).
    let mut quoted = false;
    let parts = value.split(|c| {
        if c == '"' {
            quoted = !quoted;
        }
        c == ';' && !quoted
    });
    let mut plain = None;
    for part in parts.map(str::trim) {
        if let Some(v) = part.strip_prefix("filename*=") {
            let encoded = v.split_once("''").map(|(_, rest)| rest).unwrap_or(v);
            if let Ok(decoded) = crate::text::percent_decode(encoded.trim_matches('"')) {
                return Some(decoded);
            }
        } else if let Some(v) = part.strip_prefix("filename=") {
            plain = Some(v.trim_matches('"').to_string());
        }
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_disposition() {
        assert_eq!(
            filename_from_disposition("attachment; filename*=UTF-8''menu%202.pdf").as_deref(),
            Some("menu 2.pdf")
        );
        assert_eq!(
            filename_from_disposition("attachment; filename=\"m_1.eml\"").as_deref(),
            Some("m_1.eml")
        );
        assert_eq!(
            filename_from_disposition("attachment; filename=\"a; b.pdf\"").as_deref(),
            Some("a; b.pdf")
        );
        assert_eq!(filename_from_disposition("inline"), None);
    }

    fn spawn_http_mock(
        handler: impl Fn(&str) -> (u16, String) + Send + Sync + 'static,
    ) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let paths = Arc::new(std::sync::Mutex::new(Vec::new()));
        let paths_bg = paths.clone();
        let handler = Arc::new(handler);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (paths, handler) = (paths_bg.clone(), handler.clone());
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut stream = stream;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                        loop {
                            let mut h = String::new();
                            if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                                break;
                            }
                        }
                        paths.lock().unwrap().push(path.clone());
                        let (status, body) = handler(&path);
                        let resp = format!(
                            "HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                            body.len()
                        );
                        if stream.write_all(resp.as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        (url, paths)
    }

    fn client(url: String) -> Client {
        Client::new(&Config {
            api_url: url,
            api_token: "tok".into(),
            poll_seconds: 60,
            local_cache: true,
        })
    }

    #[test]
    fn boot_uses_single_request_on_current_worker() {
        let (url, paths) = spawn_http_mock(|path| {
            assert_eq!(path, "/api/boot?folder=inbox&limit=50");
            (
                200,
                serde_json::json!({
                    "user": { "name": "owner", "role": "admin" },
                    "identities": [{ "name": "Me", "email": "me@example.org" }],
                    "default_identity": { "name": "Me", "email": "me@example.org" },
                    "counts": { "screener": 1, "inbox": 2, "inbox_unread": 1 },
                    "labels": [{ "id": "l_1", "name": "Work", "color": "#1d76db", "threads": 1, "unread": 1 }],
                    "screener": [{ "email": "new@example.net", "name": "New", "thread_count": 1, "last_at": 100 }],
                    "threads": [{ "id": "t_1", "subject": "Hello", "folder": "inbox", "unread": true, "last_at": 200 }]
                })
                .to_string(),
            )
        });
        let client = client(url);
        let boot = client.boot("inbox", 50, false).unwrap();
        assert_eq!(boot.user.as_ref().map(|u| u.is_admin()), Some(true));
        assert_eq!(boot.counts.inbox_unread, 1);
        assert_eq!(boot.labels.len(), 1);
        assert_eq!(boot.screener.len(), 1);
        assert_eq!(boot.threads.len(), 1);
        assert_eq!(paths.lock().unwrap().as_slice(), &["/api/boot?folder=inbox&limit=50"]);
    }

    #[test]
    fn boot_falls_back_cleanly_on_older_worker_without_api_boot() {
        let (url, paths) = spawn_http_mock(|path| {
            match path {
            p if p.starts_with("/api/boot") => (404, r#"{"error":"not found"}"#.into()),
            "/api/me" => (200, r#"{"user":{"name":"owner","role":"admin"}}"#.into()),
            "/api/identities" => (
                200,
                r#"{"identities":[{"name":"Me","email":"me@example.org"}],"default":{"name":"Me","email":"me@example.org"}}"#
                    .into(),
            ),
            "/api/counts" => (200, r#"{"screener":1,"inbox":1,"inbox_unread":1}"#.into()),
            "/api/labels" => (404, r#"{"error":"not found"}"#.into()),
            "/api/screener" => (
                200,
                r#"{"senders":[{"email":"new@example.net","name":"New","thread_count":1,"last_at":5}]}"#.into(),
            ),
            p if p.starts_with("/api/threads?") => (
                200,
                r#"{"threads":[{"id":"t_1","subject":"Unread","folder":"inbox","unread":true,"last_at":10},{"id":"t_2","subject":"Read","folder":"inbox","unread":false,"last_at":9}]}"#
                    .into(),
            ),
            _ => (404, r#"{"error":"not found"}"#.into()),
        }
        });
        let client = client(url);
        let boot = client.boot("inbox", 50, true).unwrap();
        assert_eq!(boot.user.as_ref().map(|u| u.name.as_str()), Some("owner"));
        assert_eq!(boot.identities.len(), 1);
        assert_eq!(boot.counts.screener, 1);
        assert!(boot.labels.is_empty(), "pre-label workers still fall back cleanly");
        assert_eq!(boot.screener.len(), 1);
        assert_eq!(boot.threads.len(), 1, "unread=true filters threads from old workers");
        assert_eq!(boot.threads[0].id, "t_1");

        // Second boot remembers 404 and skips hitting /api/boot again.
        paths.lock().unwrap().clear();
        let _ = client.boot("inbox", 50, false).unwrap();
        assert!(
            !paths.lock().unwrap().iter().any(|p| p.starts_with("/api/boot")),
            "should cache boot_unsupported after 404"
        );
    }

    fn param(path: &str, name: &str) -> Option<String> {
        let (_, query) = path.split_once('?')?;
        query
            .split('&')
            .find_map(|p| p.strip_prefix(name)?.strip_prefix('='))
            .map(str::to_string)
    }

    /// `total` drafts saved in one millisecond, listed as the worker lists them: at most `most` a page.
    fn drafts_worker(total: usize, most: usize) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        spawn_http_mock(move |path| {
            // The cursor names the last draft of the page before.
            let from = param(path, "cursor").map_or(0, |c| {
                total - c.strip_prefix("1000.d_").unwrap().parse::<usize>().unwrap() + 1
            });
            let to = (from + param(path, "limit").unwrap().parse::<usize>().unwrap().min(most)).min(total);
            let drafts: Vec<_> = (from..to)
                .map(|i| serde_json::json!({ "id": format!("d_{}", total - i), "to": [{ "name": "", "email": "ann@x.com" }], "snippet": "First words", "attachment_count": 2, "updated_at": 1000 }))
                .collect();
            let mut page = serde_json::json!({ "drafts": drafts });
            if to < total {
                page["next_cursor"] = format!("1000.d_{}", total - to + 1).into();
                page["next_before"] = 1000.into();
            }
            (200, page.to_string())
        })
    }

    #[test]
    fn drafts_are_paged_through_by_cursor_to_the_limit_or_the_end() {
        let ids = |page: &DraftPage| -> Vec<String> { page.drafts.iter().map(|d| d.id.clone()).collect() };
        let expected =
            |from: usize, to: usize| -> Vec<String> { (to..=from).rev().map(|i| format!("d_{i}")).collect() };

        let (url, paths) = drafts_worker(450, 200);
        let client = client(url);
        let all = client.drafts(None, None).unwrap();
        assert_eq!(ids(&all), expected(450, 1));
        assert_eq!(all.next_cursor, None);
        assert_eq!(
            *paths.lock().unwrap(),
            [
                "/api/drafts?limit=200",
                "/api/drafts?limit=200&cursor=1000.d_251",
                "/api/drafts?limit=200&cursor=1000.d_51",
            ]
        );
        assert_eq!(
            (all.drafts[0].snippet.as_str(), all.drafts[0].attachment_count),
            ("First words", 2)
        );

        // As many as asked for, across the worker's pages, and the rest from where they end.
        let first = client.drafts(None, Some(230)).unwrap();
        assert_eq!(ids(&first), expected(450, 221));
        let rest = client.drafts(first.next_cursor.as_deref(), Some(5000)).unwrap();
        assert_eq!(ids(&rest), expected(220, 1));
        assert_eq!(rest.next_cursor, None);
        assert_eq!(client.drafts(None, Some(0)).unwrap().drafts.len(), 1);
    }

    #[test]
    fn an_older_worker_s_whole_drafts_are_listed_and_paged_by_time() {
        // v0.14.0: each draft whole, and where the next page begins by time alone.
        let (url, paths) = spawn_http_mock(|path| {
            let whole = |id: &str, at: i64| serde_json::json!({ "id": id, "subject": "Plan", "text": "First go.\n> quoted", "attachments": [{ "id": "da_1", "filename": "a.pdf" }], "updated_at": at });
            let page = match param(path, "before").as_deref() {
                None => serde_json::json!({ "drafts": [whole("d_2", 2000)], "next_before": 2000 }),
                Some("2000") => serde_json::json!({ "drafts": [whole("d_1", 1000)] }),
                _ => return (400, r#"{"error":"before must be a time"}"#.into()),
            };
            (200, page.to_string())
        });
        let all = client(url).drafts(None, None).unwrap();
        assert_eq!(
            *paths.lock().unwrap(),
            ["/api/drafts?limit=200", "/api/drafts?limit=200&before=2000"]
        );
        assert_eq!(
            all.drafts.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
            ["d_2", "d_1"]
        );
        assert_eq!(
            (all.drafts[0].snippet.as_str(), all.drafts[0].attachment_count),
            ("First go.", 1)
        );
    }
}
