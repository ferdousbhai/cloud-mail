# The Screener

First-time senders do not enter your Inbox; they wait in the **Screener** for a one-time decision per lowercase address:

- **Yes** (`y` in app, `cloudmail screener approve <email>`): moves waiting mail to Inbox; future mail delivers straight there.
- **No** (`n` in app, `cloudmail screener block <email>`): moves mail to Blocked (marked read), hides future mail, and never bounces. Re-approving later moves blocked mail back to Inbox as unread.

Inspect waiting senders with `cloudmail screener` and decided senders with `cloudmail senders`.

## Who bypasses the Screener

- Anyone you email (To, Cc, or Bcc) is auto-approved. On a shared mailbox, auto-approval applies only to the member who sent the message.
- Verified replies (`In-Reply-To`/`References`) to a message you sent, from a non-blocked address on the same organizational domain as an approved To/Cc recipient (e.g., a colleague or out-of-office reply after emailing `contact@`), join that thread in Inbox without auto-approving the address for unrelated mail.
- Direct mailboxes configured with `:direct` (`screen: false`, e.g., `support@a.com:direct`) deliver unknown senders straight to Inbox.
- Mail from your own addresses goes to Inbox only when authenticated (below).

Addresses on your domain without a mailbox entry are screened by default.

## Sender authentication (anti-spoofing)

Screening trusts `From` only when the message is **verified**: DMARC passed, or (when the domain publishes no DMARC policy) DKIM or SPF passed aligned with the `From` organizational domain. Any other DMARC verdict fails verification.

Unverified mail:
- Cannot use an existing approval: it waits in the Screener even for approved senders.
- Cannot join an existing thread (by `In-Reply-To`/`References` or 7-day subject fallback) and cannot lift a thread out of the Screener.
- Claiming one of your own addresses goes straight to Blocked.

Pending senders otherwise cannot slip into existing Inbox/Archive threads; until approved, their mail only appends to their own Screener thread. Domains without working SPF or DKIM intentionally wait in the Screener every time.
