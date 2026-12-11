import { Observable } from 'rxjs';
import { DeviceInfo, EngineEvent } from '../engine/events';
import { Contact, Conversation, Notice, Prompt } from './state';

export interface Booted {
  profile: string;
  device: DeviceInfo;
  conversations: Record<string, Conversation>;
}

export interface Sent {
  id: string;
  to: string;
  text: string;
  at: number;
}

export interface AppActions {
  /** Opens this browser's device and its history; starts it if linked. */
  boot(profile: string): Observable<Booted>;
  /** The message `address`'s wallet signs to link this device. */
  askLink(address: string): Observable<{ address: string; message: string }>;
  /** Links through the injected wallet: it picks the account and signs. */
  linkWithWallet(): Observable<string>;
  /** Links with a signature pasted from any EIP-191 wallet. */
  linkWithSignature(signature: string): Observable<string>;
  /** Finds relays (the given ones, else the registry's) and runs the engine. */
  startEngine(relays: string[]): Observable<string[]>;
  engineEvent(event: EngineEvent): Observable<EngineEvent>;
  send(text: string): Observable<Sent>;
  addContact(contact: Contact): Observable<Contact>;
  rename(nickname: string): Observable<string>;
  /** The prompt line: `0x… nick` for a new conversation, or a nickname. */
  answer(text: string): Observable<never>;
  /** Opens `address`'s conversation; an empty address closes it. */
  open(address: string): Observable<string>;
  /** Moves the selection by `delta` in the list (±Infinity: first / last). */
  step(delta: number): Observable<number>;
  openPrompt(prompt: Prompt): Observable<Prompt>;
  closePrompt(): Observable<void>;
  toggleHelp(): Observable<void>;
  toggleDetails(): Observable<void>;
  /** Copies yours (`'mine'`), the open conversation's address, or the link message. */
  copy(which: 'mine' | 'theirs' | 'link'): Observable<Notice>;
  notify(notice: Notice | null): Observable<Notice | null>;
  fail(error: string): Observable<string>;
}
