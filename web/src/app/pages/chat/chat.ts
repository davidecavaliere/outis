import { injector } from '@microphi/di';
import { Component, css, html, Input } from '@microphi/flux';
import { AppStore } from '../../store/app.store';

/** The TUI's one screen: header, contacts | conversation, footer. */
@Component({
  selector: 'o-chat',
  style: css`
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
      display: flex;
      flex-direction: column;
      min-height: 0;
      min-width: 0;
    }
    o-conversation {
      flex: 1;
    }
    /* Phones: the list, or the open conversation. */
    @media (max-width: 720px) {
      .panes {
        grid-template-columns: 1fr;
      }
      .panes.reading o-contacts,
      .panes:not(.reading) .right {
        display: none;
      }
    }
  `,
  template: html`
    <o-header></o-header>
    <div class="panes" [class.reading]="!!active$">
      <o-contacts [focused]="zone === 'list'"></o-contacts>
      <div class="right">
        <o-conversation [focused]="zone === 'composer'"></o-conversation>
        <o-prompt fx-if="prompt$"></o-prompt>
      </div>
    </div>
    <o-footer [zone]="zone"></o-footer>
    <o-help fx-if="help$"></o-help>
  `,
})
export class Chat {
  private readonly store = injector(AppStore);
  @Input() zone: 'list' | 'composer' = 'composer';
  readonly active$ = this.store.select((s) => s.active);
  readonly prompt$ = this.store.select((s) => s.prompt);
  readonly help$ = this.store.select((s) => s.help);
}
