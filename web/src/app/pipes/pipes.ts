import { Pipe, PipeTransform } from '@angular/core';
import { displayName, shortAddress } from '../store/model';
import { Contact, Delivery } from '../store/state';

@Pipe({ name: 'short' })
export class ShortPipe implements PipeTransform {
  transform(address: string | null | undefined): string {
    return address ? shortAddress(address) : '';
  }
}

@Pipe({ name: 'name' })
export class NamePipe implements PipeTransform {
  transform(contact: Contact): string {
    return displayName(contact);
  }
}

export interface Mark {
  glyph: string;
  /** Colour role, a global `o-*` class. */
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
@Pipe({ name: 'mark' })
export class MarkPipe implements PipeTransform {
  transform(delivery: Delivery): Mark {
    return MARKS[delivery];
  }
}

/** `14:05`, or `3 Dec 14:05` for another day. */
@Pipe({ name: 'stamp' })
export class StampPipe implements PipeTransform {
  transform(unix: number, today: number = Date.now()): string {
    const date = new Date(unix * 1000);
    const time = date.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false });
    const sameDay = new Date(today).toDateString() === date.toDateString();
    return sameDay
      ? time
      : `${date.toLocaleDateString([], { day: 'numeric', month: 'short' })} ${time}`;
  }
}
