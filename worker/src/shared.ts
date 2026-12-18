/**
 * Shared mailboxes (`cloudmail mailbox share`): what one member sends from one, the others see. Incoming mail needs
 * nothing here: ingest.ts stores a copy for every member, as it would for mail to two people here.
 */
import { memberIds } from "./mailboxes";
import { type NewMessage, storeMessage } from "./store";
import { scheduleNotifyWatchers } from "./watchers";

/**
 * A message `senderId` sent from a shared mailbox, kept by each other member too: in their own copy of the
 * conversation (found, as for incoming mail, by the Message-IDs it refers to), or else as a conversation of its own in
 * their Archive, as the sender's is. Only the sender's Screener lets in whoever it was written to: each member's
 * Screener is theirs to decide, and one member's mail must not let anyone past another's. The mail has gone out, so
 * this never fails the send.
 */
export async function shareSent(env: Env, senderId: string, sent: NewMessage, ctx?: ExecutionContext): Promise<void> {
  let others: string[];
  try {
    others = (await memberIds(env, sent.from.email)).filter((id) => id !== senderId);
  } catch (err) {
    console.error("shared mailbox members", err);
    return;
  }
  for (const userId of others) {
    try {
      await storeMessage(env, { ...sent, userId, threadId: undefined, newThreadFolder: "archive", markRead: false });
      await scheduleNotifyWatchers(env, userId, ctx);
    } catch (err) {
      console.error("sent from a shared mailbox, but not kept for a member", err);
    }
  }
}
