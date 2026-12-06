import { keyName } from './keys';

const key = (init: KeyboardEventInit) => keyName(new KeyboardEvent('keydown', init));

describe('keyName', () => {
  it('names keys the way the TUI matches them', () => {
    expect(key({ key: 'n', ctrlKey: true })).toBe('ctrl+n');
    expect(key({ key: 'ArrowUp', altKey: true })).toBe('alt+up');
    expect(key({ key: 'Tab', shiftKey: true })).toBe('shift+tab');
    expect(key({ key: 'G', shiftKey: true })).toBe('G');
    expect(key({ key: 'F1' })).toBe('f1');
    expect(key({ key: 'Escape' })).toBe('escape');
  });

  it('reads alt+letter from the key code, whatever the layout prints', () => {
    expect(key({ key: '¥', code: 'KeyY', altKey: true })).toBe('alt+y');
  });
});
