import { Injectable } from '@angular/core';
import { Conversation } from '../store/state';

/**
 * Contacts and messages, per profile, in `localStorage` next to the device's
 * keys (`outis/<profile>/history.json`). Plain text, as on disk for the TUI.
 */
@Injectable({ providedIn: 'root' })
export class History {
  load(profile: string): Record<string, Conversation> {
    try {
      const text = localStorage.getItem(this.name(profile));
      return text ? (JSON.parse(text) as Record<string, Conversation>) : {};
    } catch {
      return {};
    }
  }

  save(profile: string, conversations: Record<string, Conversation>): void {
    localStorage.setItem(this.name(profile), JSON.stringify(conversations));
  }

  private name(profile: string): string {
    return `outis/${profile}/history.json`;
  }
}

/** Most recent conversation first. */
export function recentFirst(conversations: Record<string, Conversation>): string[] {
  const last = (c: Conversation) => c.messages.at(-1)?.sentAt ?? 0;
  return Object.keys(conversations).sort((a, b) => last(conversations[b]) - last(conversations[a]));
}
