import { EngineEvent } from '../engine/events';
import { AppState, Contact, Conversation, Delivery, Message } from './state';

/** Addresses compare case-insensitively; state keys are lower-case. */
export const key = (address: string): string => address.toLowerCase();

const RANK: Partial<Record<Delivery, number>> = { sending: 0, failed: 0, mailbox: 1, direct: 2, read: 3 };

/** The further of two outcomes: one device reached is enough. */
function further(current: Delivery, next: Delivery): Delivery {
  return (RANK[next] ?? 0) > (RANK[current] ?? 0) || current === 'failed' ? next : current;
}

function conversation(state: AppState, address: string): Conversation {
  return (
    state.conversations[key(address)] ?? {
      contact: { address, nickname: null },
      messages: [],
      unread: 0,
    }
  );
}

/** `state` with `address`'s conversation replaced and moved to the top. */
export function withConversation(state: AppState, address: string, next: Conversation): AppState {
  const k = key(address);
  return {
    ...state,
    conversations: { ...state.conversations, [k]: next },
    order: [k, ...state.order.filter((o) => o !== k)],
  };
}

function updateMessage(
  state: AppState,
  address: string,
  id: string,
  change: (m: Message) => Message,
): AppState {
  const k = key(address);
  const current = state.conversations[k];
  if (!current?.messages.some((m) => m.id === id)) return state;
  const messages = current.messages.map((m) => (m.id === id ? change(m) : m));
  return { ...state, conversations: { ...state.conversations, [k]: { ...current, messages } } };
}

function append(state: AppState, address: string, message: Message): AppState {
  const current = conversation(state, address);
  if (current.messages.some((m) => m.id === message.id)) return state;
  const unseen = message.dir === 'in' && key(address) !== state.active;
  return withConversation(state, address, {
    ...current,
    messages: [...current.messages, message],
    unread: current.unread + (unseen ? 1 : 0),
  });
}

/** What an engine event does to the state. */
export function applyEvent(state: AppState, event: EngineEvent): AppState {
  switch (event.type) {
    case 'reachable':
      return { ...state, conn: 'online', error: null };
    case 'offline':
      return { ...state, conn: 'reconnecting' };
    case 'received':
      return append(state, event.from, {
        id: event.id,
        dir: 'in',
        text: event.text,
        sentAt: event.sentAt,
        at: event.receivedAt,
        delivery: event.via === 'mailbox' ? 'waited' : 'received',
        device: event.device,
      });
    case 'sentElsewhere':
      return append(state, event.to, {
        id: event.id,
        dir: 'out',
        text: event.text,
        sentAt: event.sentAt,
        at: event.receivedAt,
        delivery: 'elsewhere',
      });
    case 'sent':
      return updateMessage(state, event.to, event.id, (m) => ({
        ...m,
        delivery: further(m.delivery, event.via),
        reason: undefined,
        at: event.at,
      }));
    case 'receipt':
      return updateMessage(state, event.from, event.id, (m) => ({
        ...m,
        delivery: further(m.delivery, event.kind === 'read' ? 'read' : 'direct'),
        at: event.at,
      }));
    case 'undeliverable':
      return updateMessage(state, event.to, event.id, (m) =>
        m.delivery === 'sending' ? { ...m, delivery: 'failed', reason: event.reason, at: event.at } : m,
      );
    case 'noDevices':
      return updateMessage(state, event.to, event.id, (m) => ({
        ...m,
        delivery: 'failed',
        reason: 'no device of theirs is known to any relay yet',
        at: event.at,
      }));
  }
}

/** A contact's display name. */
export function displayName(contact: Contact): string {
  return contact.nickname ?? shortAddress(contact.address);
}

/** `0xD876…FbC2`. */
export function shortAddress(address: string): string {
  return address.length > 12 ? `${address.slice(0, 6)}…${address.slice(-4)}` : address;
}

/** Messages of theirs on screen and not yet receipted. */
export function unseen(c: Conversation): Message[] {
  return c.messages.filter((m) => m.dir === 'in' && !m.seen && m.device);
}
