import { mark, stamp } from './pipes';

describe('pipes', () => {
  it('marks deliveries with the TUI glyphs', () => {
    expect(['sending', 'mailbox', 'direct', 'read', 'failed', 'elsewhere'].map((d) => mark(d as never).glyph)).toEqual(
      ['○', '◐', '●', '◉', '✗', '◇'],
    );
  });

  it('stamps today with the time only, other days with the date', () => {
    const now = new Date(2026, 11, 6, 15, 0).getTime();
    const today = new Date(2026, 11, 6, 14, 5).getTime() / 1000;
    const before = new Date(2026, 11, 3, 9, 30).getTime() / 1000;
    expect(stamp(today, now)).toBe('14:05');
    expect(stamp(before, now)).toMatch(/3.*09:30/);
  });
});
