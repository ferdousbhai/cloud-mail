/**
 * Shared mailboxes (`cloudmail mailbox share`): what one member sends from one, the others see. Incoming mail needs
 * nothing here: ingest.ts stores a copy for every member, as it would for mail to two people here.
 */
import { mailboxes, memberIds } from "./mailboxes";
import { type NewMessage, senderStatus, setSenderStatus, storeMessage } from "./store";
import type { Address } from "./util";
import { notifyWatchers } from "./watchers";

/**
 * A message `senderId` sent from a shared mailbox, kept by each other member too: in their own copy of the
 * conversation (found, as for incoming mail, by the Message-IDs it refers to), or else as a conversation of its own in
 * their Archive, as the sender's is. Whoever it was written to is screened in for them as for the sender, unless they
 * have decided on that sender already: their own decisions stand. The mail has gone out, so this never fails the send.
 */
export async function shareSent(env: Env, senderId: string, sent: NewMessage, recipients: Address[]): Promise<void> {
  let others: string[];
  try {
    others = (await memberIds(env, sent.from.email)).filter((id) => id !== senderId);
  } catch (err) {
    console.error("shared mailbox members", err);
    return;
  }
  for (const userId of others) {
    try {
      await storeMessage(env, { ...sent, userId, threadId: undefined, newThreadFolder: "archive" });
      const own = new Set((await mailboxes(env, userId)).map((b) => b.email));
      for (const r of recipients) {
        if (own.has(r.email)) continue;
        const status = await senderStatus(env, userId, r.email);
        if (!status || status === "pending") await setSenderStatus(env, userId, r.email, r.name || null, "approved");
      }
      await notifyWatchers(env, userId);
    } catch (err) {
      console.error("sent from a shared mailbox, but not kept for a member", err);
    }
  }
}
