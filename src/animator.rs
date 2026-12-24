//! Decides how the cat looks. The brain says what she is doing; this picks the frame.

use crate::brain::S;
use crate::cats::{Cat, Clip};

/// Everything the brain tells the animator.
pub struct View {
    pub state: S,
    /// seconds spent in this state, and how long the state is planned to last
    pub t: f32,
    pub dur: f32,
    /// distance walked or run, counted in frames
    pub phase: f32,
    pub rising: bool,
    pub facing: f32,
    /// on-screen scale
    pub k: f32,
    /// sitting: facing us, which way she is looking, eyes shut
    pub front: bool,
    pub look: usize,
    pub blinking: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub frame: usize,
    pub flip: bool,
    pub dx: f32,
    pub ysc: f32,
}

/// How long one play-through of a timed clip takes.
pub fn length(c: &Clip) -> f32 {
    c.frames.iter().map(|f| f.1).sum()
}

fn at(c: &Clip, t: f32) -> usize {
    let mut acc = 0.0;
    for &(f, d) in c.frames {
        acc += d;
        if t < acc {
            return f;
        }
    }
    c.frames[c.frames.len() - 1].0
}

fn looped(c: &Clip, t: f32) -> usize {
    at(c, t % length(c))
}

fn nth(c: &Clip, n: usize) -> usize {
    c.frames[n % c.frames.len()].0
}

pub fn pose(cat: &Cat, v: &View) -> Pose {
    let mut dx = 0.0;
    let mut ysc = 1.0;
    let frame = match v.state {
        S::Sit => match (v.front, v.blinking) {
            (false, false) => nth(&cat.sit, v.look),
            (false, true) => nth(&cat.sit_blink, 0),
            (true, false) => nth(&cat.sit_front, v.look),
            (true, true) => nth(&cat.sit_front_blink, 0),
        },
        S::Stand => nth(&cat.stand, 0),
        S::Walk => nth(&cat.walk, v.phase as usize),
        S::Run | S::Chase => nth(&cat.run, v.phase as usize),
        S::Crouch => {
            dx = (v.t * 52.0).sin() * 2.2 * v.k; // butt wiggle
            nth(&cat.crouch, 0)
        }
        S::Air => nth(if v.rising { &cat.jump } else { &cat.fall }, 0),
        S::Land => nth(&cat.land, 0),
        S::Play => looped(&cat.play, v.t),
        S::Groom => looped(&cat.groom, v.t),
        S::Stretch => at(&cat.stretch, v.t),
        S::Look => nth(&cat.look_back, 0),
        S::Settle => at(&cat.settle, v.t),
        S::Sleep => looped(&cat.sleep, v.t),
        S::Wake => at(&cat.wake, v.t),
        S::Purr => {
            ysc = 1.0 + 0.012 * (v.t * 46.0).sin(); // purr tremor
            nth(if v.dur - v.t < 0.35 { &cat.purr_end } else { &cat.purr }, 0)
        }
        S::Held => nth(&cat.held, 0),
    };
    Pose { frame, flip: v.facing < 0.0, dx, ysc }
}
