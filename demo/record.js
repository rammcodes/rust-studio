// Records demo/app.html the way the Windows recorder will record a real app:
// video without a cursor, plus a separate log of shaky, human mouse movement.
//
// usage: node demo/record.js [output folder]
const { chromium } = require('playwright');
const { spawn, execFileSync } = require('child_process');
const fs = require('fs'), os = require('os'), path = require('path');

const OUT = path.resolve(process.argv[2] || path.join(__dirname, 'recording'));
const W = 1280, H = 720, SCALE = 2, FPS = 60, DURATION = 16.5, WORKERS = 4;

// Each stop: arrive at (x, y) at time t; optionally click there.
const stops = [
  { t: 0.0, x: 600, y: 430 },
  { t: 0.7, x: 604, y: 426 },
  { t: 1.85, x: 1183, y: 50, click: 2.05 },
  { t: 3.0, x: 560, y: 274, click: 3.2 },
  { t: 3.55, x: 566, y: 281 },
  { t: 5.0, x: 566, y: 281 },
  { t: 5.65, x: 530, y: 361, click: 5.85 },
  { t: 6.7, x: 786, y: 424, click: 6.9 },
  { t: 7.5, x: 706, y: 330 },
  { t: 8.7, x: 700, y: 334 },
  { t: 9.8, x: 72, y: 184, click: 10.0 },
  { t: 11.3, x: 1130, y: 50, click: 11.5 },
  { t: 12.5, x: 948, y: 330 },
  { t: 13.0, x: 950, y: 326 },
  { t: 13.7, x: 1066, y: 300 },
  { t: 16.5, x: 1070, y: 304 },
];
const typing = [...'Spring launch'].map((ch, i) => ({ t: 3.65 + i * 0.1 + (i * 37 % 5) * 0.008, ch }));

let seed = 7;
const random = () => ((seed = (seed * 16807) % 2147483647) / 2147483647) * 2 - 1;

function mousePath() {
  const log = [];
  let wobble = [0, 0];
  for (let i = 1; i < stops.length; i++) {
    const a = stops[i - 1], b = stops[i];
    const t0 = (a.click || a.t) + (a.click ? 0.12 : 0), span = b.t - t0;
    const dist = Math.hypot(b.x - a.x, b.y - a.y);
    if (dist < 1) continue;
    const bow = dist * 0.07 * (i % 2 ? 1 : -1), nx = -(b.y - a.y) / dist, ny = (b.x - a.x) / dist;
    for (let t = t0; t < b.t; t += 0.008) {
      const k = (t - t0) / span;
      // People throw the mouse most of the way, overshoot, then correct.
      const e = 1 - Math.pow(1 - k, 3.2) * (1 + 3.2 * k * 0.9) + 0.03 * Math.sin(k * Math.PI * 2) * (k > 0.5 ? -1 : 0);
      const shake = Math.min(1, dist / 80) * Math.sin(Math.PI * k);
      wobble = wobble.map(w => w * 0.72 + random() * 2.6);
      const side = bow * Math.sin(Math.PI * Math.min(1, e));
      log.push({ t, x: a.x + (b.x - a.x) * e + nx * side + wobble[0] * shake, y: a.y + (b.y - a.y) * e + ny * side + wobble[1] * shake });
    }
    log.push({ t: b.t, x: b.x, y: b.y });
  }
  return log.map(p => ({ t: p.t, x: Math.round(p.x * SCALE) / SCALE, y: Math.round(p.y * SCALE) / SCALE }));
}

async function capture(page, cdp, from, to, dir, shapes) {
  const moves = mousePath();
  const actions = [
    ...stops.filter(s => s.click).flatMap(s => [{ t: s.click, run: () => page.mouse.down() }, { t: s.click + 0.09, run: () => page.mouse.up() }]),
    ...typing.map(k => ({ t: k.t, run: () => page.keyboard.press(k.ch) })),
  ].sort((a, b) => a.t - b.t);
  let m = 0, a = 0, at = stops[0];
  for (let i = 0; i < to; i++) {
    const t = i / FPS;
    let moved = i === 0;
    while (m < moves.length && moves[m].t <= t) { at = moves[m++]; moved = true; }
    if (moved) await page.mouse.move(at.x, at.y);
    while (a < actions.length && actions[a].t <= t) await actions[a++].run();
    const cursor = await page.evaluate(([ms, x, y]) => { advance(ms); const e = document.elementFromPoint(x, y); return e ? getComputedStyle(e).cursor : 'auto' }, [1000 / FPS, at.x, at.y]);
    if (i < from) continue;
    shapes[i] = cursor === 'pointer' ? 'hand' : cursor === 'text' ? 'text' : 'arrow';
    const { data } = await cdp.send('Page.captureScreenshot', { format: 'png', optimizeForSpeed: true });
    fs.writeFileSync(path.join(dir, `${String(i).padStart(5, '0')}.png`), Buffer.from(data, 'base64'));
  }
}

(async () => {
  const frames = Math.round(DURATION * FPS), dir = fs.mkdtempSync(path.join(os.tmpdir(), 'studio-demo-'));
  const shapes = [];
  // Every worker replays the same script but only photographs its own part.
  await Promise.all(Array.from({ length: WORKERS }, async (_, w) => {
    const browser = await chromium.launch({ args: ['--force-device-scale-factor=' + SCALE] });
    const page = await browser.newPage({ viewport: { width: W, height: H }, deviceScaleFactor: SCALE });
    await page.goto('file://' + path.join(__dirname, 'app.html'));
    await page.evaluate(() => document.fonts.ready);
    const cdp = await page.context().newCDPSession(page);
    await capture(page, cdp, Math.round(frames * w / WORKERS), Math.round(frames * (w + 1) / WORKERS), dir, shapes);
    await browser.close();
  }));

  fs.mkdirSync(OUT, { recursive: true });
  execFileSync('ffmpeg', ['-hide_banner', '-loglevel', 'error', '-y', '-r', String(FPS), '-i', path.join(dir, '%05d.png'),
    '-vf', 'scale=out_color_matrix=bt709:out_range=tv,format=yuv444p', '-colorspace', 'bt709', '-color_primaries', 'bt709', '-color_trc', 'iec61966-2-1', '-color_range', 'tv',
    '-c:v', 'libx264', '-preset', 'veryfast', '-crf', '8', path.join(OUT, 'screen.mp4')], { stdio: 'inherit' });
  fs.rmSync(dir, { recursive: true });

  const px = v => Math.round(v * SCALE);
  const events = mousePath().map(p => ({ t: p.t, type: 'move', x: px(p.x), y: px(p.y) }));
  events.unshift({ t: 0, type: 'move', x: px(stops[0].x), y: px(stops[0].y) });
  for (const s of stops.filter(s => s.click)) {
    events.push({ t: s.click, type: 'down', x: px(s.x), y: px(s.y) }, { t: s.click + 0.09, type: 'up', x: px(s.x), y: px(s.y) });
  }
  events.push(...typing.map(k => ({ t: k.t, type: 'key' })));
  shapes.forEach((shape, i) => { if (shape !== shapes[i - 1]) events.push({ t: i / FPS, type: 'cursor', shape }); });
  events.sort((a, b) => a.t - b.t);
  fs.writeFileSync(path.join(OUT, 'events.jsonl'), events.map(e => JSON.stringify({ ...e, t: +e.t.toFixed(4) })).join('\n') + '\n');
  fs.writeFileSync(path.join(OUT, 'meta.json'), JSON.stringify({ width: W * SCALE, height: H * SCALE, fps: FPS, duration: DURATION, ui_scale: SCALE }, null, 2) + '\n');
  console.log(`${frames} frames, ${events.length} events -> ${OUT}`);
})();
