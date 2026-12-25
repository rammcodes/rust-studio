use std::ops::{Add, Mul, Sub};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vec2 {
    pub x: f64,
    pub y: f64,
}

impl Vec2 {
    pub const ZERO: Self = Self::new(0.0, 0.0);

    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
    pub fn lerp(self, to: Self, k: f64) -> Self {
        self + (to - self) * k
    }
    pub fn length(self) -> f64 {
        self.x.hypot(self.y)
    }
}

impl Add for Vec2 {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y)
    }
}
impl Sub for Vec2 {
    type Output = Self;
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y)
    }
}
impl Mul<f64> for Vec2 {
    type Output = Self;
    fn mul(self, k: f64) -> Self {
        Self::new(self.x * k, self.y * k)
    }
}

/// 0 below 0, 1 above 1, smooth in between.
pub fn smoothstep(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// A critically damped spring: moves to its target as fast as it can without
/// overshooting. Solved exactly, so it is stable for any step size.
#[derive(Debug, Clone, Copy)]
pub struct Spring {
    pub pos: f64,
    vel: f64,
}

impl Spring {
    pub fn at(pos: f64) -> Self {
        Self { pos, vel: 0.0 }
    }
    pub fn step(&mut self, target: f64, omega: f64, dt: f64) -> f64 {
        let d = self.pos - target;
        let k = (self.vel + omega * d) * dt;
        let e = (-omega * dt).exp();
        self.vel = (self.vel - omega * k) * e;
        self.pos = target + (d + k) * e;
        self.pos
    }
}
