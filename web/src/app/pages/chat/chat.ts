import { AsyncPipe } from '@angular/common';
import { Component, inject, input, viewChild } from '@angular/core';
import { Contacts } from '../../components/contacts/contacts';
import { Conversation } from '../../components/conversation/conversation';
import { Footer } from '../../components/footer/footer';
import { Header } from '../../components/header/header';
import { Help } from '../../components/help/help';
import { Prompt } from '../../components/prompt/prompt';
import { AppStore } from '../../store/app.store';

/** The TUI's one screen: header, contacts | conversation, footer. */
@Component({
  selector: 'o-chat',
  imports: [AsyncPipe, Contacts, Conversation, Footer, Header, Help, Prompt],
  template: `
    <o-header />
    <div class="panes" [class.reading]="!!(active$ | async)">
      <o-contacts class="contacts" [focused]="zone() === 'list'" />
      <div class="right fx-flex fx-flex-col">
        <o-conversation class="fx-flex-1" [focused]="zone() === 'composer'" />
        @if (prompt$ | async) {
          <o-prompt />
        }
      </div>
    </div>
    <o-footer [zone]="zone()" />
    @if (help$ | async) {
      <o-help />
    }
  `,
  styles: `
    :host {
      display: grid;
      grid-template-rows: var(--o-cell) 1fr var(--o-cell);
      height: 100dvh;
      padding: 0 0.5ch;
    }
    .panes {
      display: grid;
      grid-template-columns: 28ch 1fr;
      gap: 0;
      min-height: 0;
      padding-top: calc(var(--o-cell) / 2);
    }
    .right {
      min-height: 0;
      min-width: 0;
    }
    /* Phones: the list, or the open conversation. */
    @media (max-width: 720px) {
      .panes {
        grid-template-columns: 1fr;
      }
      .panes.reading .contacts,
      .panes:not(.reading) .right {
        display: none;
      }
    }
  `,
})
export class Chat {
  private readonly store = inject(AppStore);
  readonly zone = input<'list' | 'composer'>('composer');
  readonly active$ = this.store.select((s) => s.active);
  readonly prompt$ = this.store.select((s) => s.prompt);
  readonly help$ = this.store.select((s) => s.help);
  private readonly conversation = viewChild(Conversation);

  focusComposer(): void {
    this.conversation()?.focusComposer();
  }
}
