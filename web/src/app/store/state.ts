import { DeviceInfo } from '../engine/events';

/**
 * What became of a message. Ours: sending → mailbox (their relay holds it) →
 * direct/delivered (on a device of theirs) → read; failed when no device can
 * take it; elsewhere when another device of ours sent it. Theirs: received,
 * or waited when it sat in our mailbox first.
 */
export type Delivery =
  | 'sending'
  | 'mailbox'
  | 'direct'
  | 'read'
  | 'failed'
  | 'elsewhere'
  | 'received'
  | 'waited';

export interface Message {
  id: string;
  dir: 'in' | 'out';
  text: string;
  /** The sender's clock, Unix seconds. */
  sentAt: number;
  /** Ours on arrival; for our own messages, when the last outcome came. */
  at: number;
  delivery: Delivery;
  /** Why it failed. */
  reason?: string;
  /** Theirs: the device that sent it, to receipt it. */
  device?: string;
  /** Theirs: a read receipt went back. */
  seen?: boolean;
}

export interface Contact {
  address: string;
  nickname: string | null;
}

export interface Conversation {
  contact: Contact;
  messages: Message[];
  unread: number;
}

export type Conn = 'connecting' | 'online' | 'reconnecting';
export type Phase = 'loading' | 'link' | 'chat' | 'broken';
export type Prompt = 'new' | 'rename';

export interface Notice {
  text: string;
  error: boolean;
}

export interface AppState {
  profile: string;
  phase: Phase;
  device: DeviceInfo | null;
  /** Linking: the address asked for and the message its wallet signs. */
  link: { address: string; message: string } | null;
  conn: Conn;
  relays: string[];
  /** By address, lower-case. */
  conversations: Record<string, Conversation>;
  /** Addresses, most recent conversation first. */
  order: string[];
  active: string | null;
  prompt: Prompt | null;
  help: boolean;
  details: boolean;
  notice: Notice | null;
  error: string | null;
}

export const initialState: AppState = {
  profile: 'default',
  phase: 'loading',
  device: null,
  link: null,
  conn: 'connecting',
  relays: [],
  conversations: {},
  order: [],
  active: null,
  prompt: null,
  help: false,
  details: false,
  notice: null,
  error: null,
};
