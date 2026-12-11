import { registerPipe } from '@microphi/flux';
import { displayName, shortAddress } from '../store/model';
import { Contact, Delivery } from '../store/state';

export function short(address: string | null | undefined): string {
  return address ? shortAddress(address) : '';
}

export function name(contact: Contact): string {
  return displayName(contact);
}

export interface Mark {
  glyph: string;
  /** Colour role, a shared `o-*` class. */
  role: 'o-muted' | 'o-success' | 'o-warning' | 'o-error';
  label: string;
}

const MARKS: Record<Delivery, Mark> = {
  sending: { glyph: '○', role: 'o-muted', label: 'sending: no device has answered yet' },
  mailbox: { glyph: '◐', role: 'o-warning', label: 'in their mailbox on the relay' },
  direct: { glyph: '●', role: 'o-success', label: 'on their device' },
  read: { glyph: '◉', role: 'o-success', label: 'read' },
  failed: { glyph: '✗', role: 'o-error', label: 'undeliverable' },
  elsewhere: { glyph: '◇', role: 'o-muted', label: 'sent from another of your devices' },
  received: { glyph: ' ', role: 'o-muted', label: 'received' },
  waited: { glyph: '◐', role: 'o-muted', label: 'it waited in your mailbox' },
};

/** The TUI's delivery marks: ○ ◐ ● ◉ ✗ ◇. */
export function mark(delivery: Delivery): Mark {
  return MARKS[delivery];
}

/** `14:05`, or `3 Dec 14:05` for another day. */
export function stamp(unix: number, today: number = Date.now()): string {
  const date = new Date(unix * 1000);
  const time = date.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false });
  const sameDay = new Date(today).toDateString() === date.toDateString();
  return sameDay ? time : `${date.toLocaleDateString([], { day: 'numeric', month: 'short' })} ${time}`;
}

declare module '@microphi/flux' {
  interface FluxPipes {
    short: typeof short;
    name: typeof name;
    mark: typeof mark;
    stamp: typeof stamp;
  }
}

/** Makes `| short`, `| name`, `| mark` and `| stamp` available to every template. */
export function registerPipes(): void {
  registerPipe('short', short);
  registerPipe('name', name);
  registerPipe('mark', mark);
  registerPipe('stamp', stamp);
}
