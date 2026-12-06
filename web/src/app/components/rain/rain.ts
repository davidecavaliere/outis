import { afterNextRender, Component, DestroyRef, ElementRef, inject, viewChild } from '@angular/core';

const GLYPHS = 'ΟὖτιςΝοβδψ0123456789ABCDEF░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬';

/**
 * Falling glyphs behind the onboarding screen: hex, box drawing and the
 * name in Greek. Dim, slow, and still for anyone who asks for less motion.
 */
@Component({
  selector: 'o-rain',
  template: `<canvas #canvas aria-hidden="true"></canvas>`,
  styles: `
    :host {
      position: fixed;
      inset: 0;
      z-index: 0;
      pointer-events: none;
      opacity: 0.32;
    }
    canvas {
      width: 100%;
      height: 100%;
      display: block;
    }
  `,
})
export class Rain {
  private readonly canvas = viewChild.required<ElementRef<HTMLCanvasElement>>('canvas');

  constructor() {
    const destroy = inject(DestroyRef);
    afterNextRender(() => {
      const canvas = this.canvas().nativeElement;
      const ctx = canvas.getContext('2d');
      if (!ctx) return;
      const still = matchMedia('(prefers-reduced-motion: reduce)').matches;
      const size = 16;
      let drops: number[] = [];
      const resize = () => {
        canvas.width = innerWidth;
        canvas.height = innerHeight;
        drops = Array.from({ length: Math.ceil(innerWidth / size) }, () => Math.random() * -60);
      };
      resize();
      addEventListener('resize', resize);
      let frame = 0;
      const tick = () => {
        ctx.fillStyle = 'rgba(3, 8, 6, 0.12)';
        ctx.fillRect(0, 0, canvas.width, canvas.height);
        ctx.font = `${size - 2}px 'JetBrains Mono', monospace`;
        drops.forEach((y, i) => {
          const glyph = GLYPHS[(Math.random() * GLYPHS.length) | 0];
          ctx.fillStyle = Math.random() > 0.975 ? '#c9f5d8' : '#3dff86';
          ctx.fillText(glyph, i * size, y * size);
          drops[i] = y * size > canvas.height && Math.random() > 0.98 ? 0 : y + 0.45;
        });
        if (!still) frame = requestAnimationFrame(tick);
      };
      tick();
      destroy.onDestroy(() => {
        cancelAnimationFrame(frame);
        removeEventListener('resize', resize);
      });
    });
  }
}
