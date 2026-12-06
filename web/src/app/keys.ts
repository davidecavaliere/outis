const NAMED: Record<string, string> = {
  ArrowUp: 'up',
  ArrowDown: 'down',
  Escape: 'escape',
  Enter: 'enter',
  Tab: 'tab',
  Home: 'home',
  End: 'end',
  PageUp: 'pageup',
  PageDown: 'pagedown',
};

/**
 * `ctrl+n`, `alt+up`, `shift+tab`, `G`: a key event named the way the TUI
 * matches keys. Shift shows in the character itself for printable keys.
 */
export function keyName(event: KeyboardEvent): string {
  // Alt changes `event.key` on some layouts (alt+y → ¥): use the key's code.
  const base =
    NAMED[event.key] ??
    (event.altKey && /^Key[A-Z]$/.test(event.code)
      ? event.code.slice(3).toLowerCase()
      : event.key.length > 1
        ? event.key.toLowerCase()
        : event.key);
  const mods = [
    event.ctrlKey && 'ctrl',
    event.altKey && 'alt',
    event.shiftKey && base.length > 1 && 'shift',
  ].filter(Boolean);
  return [...mods, base].join('+');
}
