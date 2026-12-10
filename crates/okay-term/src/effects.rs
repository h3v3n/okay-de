//! Animated effects: the spring-driven gliding cursor, typing pop/fade-in and the
//! backspace particle systems (sparks, pixel dust, ash).

use crate::config::{ParticleMode, Rgba};
use crate::gpu::Quad;

/// Critically damped spring (one axis).
#[derive(Clone, Copy, Debug, Default)]
pub struct Spring {
    pub x: f32,
    pub v: f32,
}

impl Spring {
    pub fn step(&mut self, target: f32, k: f32, dt: f32) {
        // Sub-step for stability at large dt / high stiffness.
        let steps = ((dt / 0.004).ceil() as usize).clamp(1, 32);
        let h = dt / steps as f32;
        let c = 2.0 * k.sqrt();
        for _ in 0..steps {
            let a = k * (target - self.x) - c * self.v;
            self.v += a * h;
            self.x += self.v * h;
        }
    }

    fn settled(&self, target: f32) -> bool {
        (self.x - target).abs() < 0.25 && self.v.abs() < 2.0
    }

    fn snap(&mut self, target: f32) {
        self.x = target;
        self.v = 0.0;
    }
}

/// The gliding cursor: a fast "head" spring for the rectangle plus a slower "tail"
/// spring that produces the Neovide-style smear between the two.
#[derive(Default)]
pub struct CursorAnim {
    head: [Spring; 4],
    tail: [Spring; 2],
    target: [f32; 4],
    initialised: bool,
}

impl CursorAnim {
    pub fn set_target(&mut self, rect: [f32; 4], glide: bool) {
        self.target = rect;
        if !self.initialised || !glide {
            self.snap();
        }
    }

    pub fn snap(&mut self) {
        for i in 0..4 {
            self.head[i].snap(self.target[i]);
        }
        self.tail[0].snap(self.target[0] + self.target[2] * 0.5);
        self.tail[1].snap(self.target[1] + self.target[3] * 0.5);
        self.initialised = true;
    }

    pub fn step(&mut self, dt: f32, stiffness: f32) {
        for i in 0..4 {
            // Size changes (shape switches, wide glyphs) settle a bit faster than motion.
            let k = if i >= 2 { stiffness * 1.6 } else { stiffness };
            self.head[i].step(self.target[i], k, dt);
        }
        let (cx, cy) = (self.target[0] + self.target[2] * 0.5, self.target[1] + self.target[3] * 0.5);
        self.tail[0].step(cx, stiffness * 0.32, dt);
        self.tail[1].step(cy, stiffness * 0.32, dt);
    }

    pub fn animating(&self) -> bool {
        let (cx, cy) = (self.target[0] + self.target[2] * 0.5, self.target[1] + self.target[3] * 0.5);
        !(self.head.iter().zip(self.target).all(|(s, t)| s.settled(t)) && self.tail[0].settled(cx) && self.tail[1].settled(cy))
    }

    pub fn rect(&self) -> [f32; 4] {
        [self.head[0].x, self.head[1].x, self.head[2].x.max(1.0), self.head[3].x.max(1.0)]
    }

    /// Smear stamps from the tail to the head (excluding the head itself), with alpha.
    pub fn trail(&self) -> Vec<([f32; 4], f32)> {
        let r = self.rect();
        let (hx, hy) = (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5);
        let (tx, ty) = (self.tail[0].x, self.tail[1].x);
        let dist = ((hx - tx).powi(2) + (hy - ty).powi(2)).sqrt();
        if dist < 1.5 {
            return Vec::new();
        }
        let spacing = (r[2].min(r[3]) * 0.4).max(1.0);
        let n = ((dist / spacing).ceil() as usize).clamp(1, 48);
        (0..n)
            .map(|i| {
                let t = i as f32 / n as f32; // 0 = tail, →1 = head
                let s = 0.45 + 0.55 * t;
                let (w, h) = (r[2] * s, r[3] * s);
                let (x, y) = (tx + (hx - tx) * t - w * 0.5, ty + (hy - ty) * t - h * 0.5);
                ([x, y, w, h], 0.10 + 0.45 * t * t)
            })
            .collect()
    }
}

/// Small deterministic xorshift RNG (no extra dependency).
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    pub fn next_f32(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }

    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next_f32()
    }
}

/// Coverage mask of a rasterised glyph, relative to the cell's top-left (physical px).
pub struct GlyphMask {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub alpha: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Particle {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    age: f32,
    delay: f32,
    ttl: f32,
    size: f32,
    color: [f32; 3],
    seed: f32,
    kind: ParticleMode,
}

const MAX_PARTICLES: usize = 6000;

pub struct Particles {
    list: Vec<Particle>,
    rng: Rng,
}

impl Default for Particles {
    fn default() -> Self {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(7);
        Self { list: Vec::new(), rng: Rng::new(seed) }
    }
}

impl Particles {
    pub fn active(&self) -> bool {
        !self.list.is_empty()
    }

    pub fn clear(&mut self) {
        self.list.clear();
    }

    /// A point inside the glyph's ink (or the cell's body without a mask).
    fn sample(&mut self, cell: [f32; 4], mask: Option<&GlyphMask>) -> (f32, f32) {
        if let Some(m) = mask.filter(|m| m.width > 0 && m.height > 0) {
            for _ in 0..24 {
                let px = (self.rng.next_f32() * m.width as f32) as u32;
                let py = (self.rng.next_f32() * m.height as f32) as u32;
                if m.alpha[(py * m.width + px.min(m.width - 1)) as usize] > 96 {
                    return (cell[0] + m.left as f32 + px as f32 + 0.5, cell[1] + m.top as f32 + py as f32 + 0.5);
                }
            }
        }
        (cell[0] + cell[2] * self.rng.range(0.15, 0.85), cell[1] + cell[3] * self.rng.range(0.25, 0.8))
    }

    /// Bursts particles for one deleted glyph in `cell` (x, y, w, h physical px).
    pub fn spawn(&mut self, mode: ParticleMode, intensity: f32, cell: [f32; 4], color: Rgba, mask: Option<&GlyphMask>, scale: f32) {
        if mode == ParticleMode::Off || self.list.len() >= MAX_PARTICLES {
            return;
        }
        let base = match mode {
            ParticleMode::Sparks => 11.0,
            ParticleMode::PixelDust => 26.0,
            ParticleMode::Ash => 30.0,
            ParticleMode::Off => 0.0,
        };
        let count = ((base * intensity).round() as usize).max(1).min(MAX_PARTICLES - self.list.len());
        let rgb = color.f32();
        let s = scale.max(0.5);
        for _ in 0..count {
            let (x, y) = self.sample(cell, mask);
            let seed = self.rng.range(0.0, 100.0);
            let p = match mode {
                ParticleMode::Sparks => {
                    let ang = self.rng.range(-std::f32::consts::PI * 0.95, -std::f32::consts::PI * 0.05);
                    let speed = self.rng.range(140.0, 470.0) * s;
                    let warm = self.rng.range(0.25, 0.6);
                    Particle {
                        x,
                        y,
                        vx: ang.cos() * speed,
                        vy: ang.sin() * speed,
                        age: 0.0,
                        delay: 0.0,
                        ttl: self.rng.range(0.32, 0.72),
                        size: self.rng.range(1.4, 2.8) * s,
                        color: [rgb[0] + (1.0 - rgb[0]) * warm, rgb[1] + (1.0 - rgb[1]) * warm, rgb[2] + (1.0 - rgb[2]) * warm],
                        seed,
                        kind: mode,
                    }
                }
                ParticleMode::PixelDust => {
                    // Snap to a coarse pixel grid so the glyph breaks into "pixels".
                    let grid = (cell[2] / 5.0).max(1.5);
                    let (gx, gy) = ((x / grid).floor() * grid, (y / grid).floor() * grid);
                    let jitter = self.rng.range(0.85, 1.1);
                    Particle {
                        x: gx,
                        y: gy,
                        vx: self.rng.range(-55.0, 55.0) * s,
                        vy: self.rng.range(-95.0, -15.0) * s,
                        age: 0.0,
                        delay: ((gx - cell[0]) / cell[2].max(1.0)).clamp(0.0, 1.0) * 0.10,
                        ttl: self.rng.range(0.45, 0.95),
                        size: grid * 0.9,
                        color: [rgb[0] * jitter, rgb[1] * jitter, rgb[2] * jitter],
                        seed,
                        kind: mode,
                    }
                }
                ParticleMode::Ash => Particle {
                    x,
                    y,
                    vx: self.rng.range(4.0, 34.0) * s,
                    vy: self.rng.range(-70.0, -18.0) * s,
                    age: 0.0,
                    delay: ((cell[1] + cell[3] - y) / cell[3].max(1.0)).clamp(0.0, 1.0) * 0.16,
                    ttl: self.rng.range(0.8, 1.5),
                    size: self.rng.range(1.0, 2.4) * s,
                    color: rgb[..3].try_into().unwrap_or([1.0; 3]),
                    seed,
                    kind: mode,
                },
                ParticleMode::Off => unreachable!(),
            };
            self.list.push(p);
        }
    }

    pub fn step(&mut self, dt: f32, scale: f32) {
        let s = scale.max(0.5);
        for p in &mut self.list {
            if p.delay > 0.0 {
                p.delay -= dt;
                continue;
            }
            p.age += dt;
            match p.kind {
                ParticleMode::Sparks => {
                    p.vy += 1100.0 * s * dt;
                    let drag = (1.0 - 1.8 * dt).max(0.0);
                    p.vx *= drag;
                    p.vy *= drag;
                }
                ParticleMode::PixelDust => {
                    p.vy += 240.0 * s * dt;
                    p.vx *= (1.0 - 1.2 * dt).max(0.0);
                }
                ParticleMode::Ash => {
                    // Rising, curling flakes.
                    p.vx += (p.age * 7.0 + p.seed).sin() * 90.0 * s * dt;
                    p.vy -= 12.0 * s * dt;
                }
                ParticleMode::Off => {}
            }
            p.x += p.vx * dt;
            p.y += p.vy * dt;
        }
        self.list.retain(|p| p.age < p.ttl);
    }

    pub fn quads(&self, out: &mut Vec<Quad>) {
        for p in &self.list {
            if p.delay > 0.0 && p.kind != ParticleMode::PixelDust {
                continue;
            }
            let t = (p.age / p.ttl).clamp(0.0, 1.0);
            let fade = 1.0 - t * t;
            match p.kind {
                ParticleMode::Sparks => {
                    let [r, g, b] = p.color;
                    let glow = p.size * 3.2;
                    out.push(Quad::soft(p.x - glow * 0.5, p.y - glow * 0.5, glow, glow, [r, g, b, 0.28 * fade], glow * 0.5, glow * 0.35));
                    // Elongate along velocity for a streak feel.
                    let speed = (p.vx * p.vx + p.vy * p.vy).sqrt();
                    let stretch = (speed / 220.0).clamp(1.0, 2.6);
                    let (w, h) = if p.vx.abs() > p.vy.abs() { (p.size * stretch, p.size) } else { (p.size, p.size * stretch) };
                    let hot = 0.5 * (1.0 - t);
                    out.push(Quad::fill(
                        p.x - w * 0.5,
                        p.y - h * 0.5,
                        w,
                        h,
                        [r + (1.0 - r) * hot, g + (1.0 - g) * hot, b + (1.0 - b) * hot, fade],
                        p.size * 0.5,
                    ));
                }
                ParticleMode::PixelDust => {
                    let [r, g, b] = p.color;
                    let sz = p.size * (1.0 - 0.35 * t);
                    out.push(Quad::fill(p.x, p.y, sz, sz, [r, g, b, fade], 0.0));
                }
                ParticleMode::Ash => {
                    // Glyph colour → glowing ember → grey ash.
                    let [r, g, b] = p.color;
                    let ash = [0.52, 0.50, 0.48];
                    let k = (t * 1.8).min(1.0);
                    let ember = (1.0 - (t * 4.0 - 0.6).abs()).max(0.0) * 0.6;
                    let c = [
                        r + (ash[0] - r) * k + ember * 0.9,
                        g + (ash[1] - g) * k + ember * 0.45,
                        b + (ash[2] - b) * k,
                    ];
                    let sz = p.size * (1.0 - 0.5 * t);
                    out.push(Quad::fill(p.x - sz * 0.5, p.y - sz * 0.5, sz, sz, [c[0], c[1], c[2], fade * 0.9], sz * 0.3));
                }
                ParticleMode::Off => {}
            }
        }
    }
}

/// Scale/alpha/offset for a typed glyph `t` seconds after it appeared.
pub fn typing_transform(style: crate::config::TypingStyle, t: f32) -> Option<(f32, f32, f32)> {
    use crate::config::TypingStyle;
    match style {
        TypingStyle::Off => None,
        TypingStyle::Pop => {
            const DUR: f32 = 0.20;
            if t >= DUR {
                return None;
            }
            let x = t / DUR;
            // easeOutBack from 0.55 → 1 with a small overshoot.
            let c1 = 2.2;
            let c3 = c1 + 1.0;
            let e = 1.0 + c3 * (x - 1.0).powi(3) + c1 * (x - 1.0).powi(2);
            Some((0.55 + 0.45 * e, (x * 3.0).min(1.0), 0.0))
        }
        TypingStyle::Fade => {
            const DUR: f32 = 0.22;
            if t >= DUR {
                return None;
            }
            let x = t / DUR;
            let e = 1.0 - (1.0 - x).powi(3);
            Some((1.0, e, (1.0 - e) * 0.35))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_converges() {
        let mut s = Spring::default();
        for _ in 0..120 {
            s.step(100.0, 700.0, 1.0 / 60.0);
        }
        assert!(s.settled(100.0), "{s:?}");
    }

    #[test]
    fn cursor_settles_and_trails() {
        let mut c = CursorAnim::default();
        c.set_target([0.0, 0.0, 10.0, 20.0], true);
        c.set_target([200.0, 0.0, 10.0, 20.0], true);
        c.step(1.0 / 60.0, 700.0);
        assert!(c.animating());
        assert!(!c.trail().is_empty());
        for _ in 0..240 {
            c.step(1.0 / 60.0, 700.0);
        }
        assert!(!c.animating());
    }

    #[test]
    fn particles_expire() {
        let mut p = Particles::default();
        for mode in [ParticleMode::Sparks, ParticleMode::PixelDust, ParticleMode::Ash] {
            p.spawn(mode, 1.0, [10.0, 10.0, 9.0, 18.0], Rgba::rgb(200, 100, 50), None, 1.0);
        }
        assert!(p.active());
        let mut q = Vec::new();
        p.quads(&mut q);
        for _ in 0..200 {
            p.step(1.0 / 60.0, 1.0);
        }
        assert!(!p.active());
    }
}
