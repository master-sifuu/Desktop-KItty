//! The cat's brain: a small state machine that decides what the cat does and which
//! sprite frame to show. It knows nothing about Windows - the platform layer feeds it
//! the time step, the work-area ("floor") and the cursor, and draws the resulting `Pose`.
//!
//! All distances are screen pixels; speeds are written in *source sprite pixels* per second
//! and multiplied by `k` (the on-screen scale), so the cat behaves identically at any size.

// ------------------------------------------------------------------ sprite frames
const SIT_A: [usize; 3] = [0, 2, 3]; // sitting, 3/4 view
const BLINK_A: usize = 1;
const SIT_B: [usize; 2] = [8, 9]; // sitting, facing us
const BLINK_B: usize = 10;
const BACK: usize = 11; // sitting, seen from behind
const RUN: [usize; 4] = [4, 5, 6, 7];
const CROUCH: usize = 20; // alert crouch (pounce wind-up)
const PAW: usize = 17; // crouch with paw raised (swat / landing)
const AIR: usize = 18; // mid-leap
const STAND: usize = 27;
const SLEEP0: usize = 28; // first of the 16 napping frames (they include the drifting "zZz")
const SLEEP_N: usize = 16;
const SLEEP_FRAME_TIME: f32 = 0.22;

type Seq = &'static [(usize, f32)];
const SETTLE: Seq = &[(20, 0.35), (16, 0.5), (12, 0.6), (13, 0.6), (14, 0.7), (28, 0.9)];
const WAKE: Seq = &[(28, 0.35), (14, 0.5), (13, 0.45), (12, 0.45), (16, 0.5), (20, 0.45)];
const STRETCH: Seq = &[(27, 0.18), (24, 0.25), (25, 0.5), (26, 1.2), (25, 0.35), (24, 0.25), (27, 0.2)];
const GROOM: Seq = &[(22, 0.3), (21, 0.4), (23, 0.3), (21, 0.3), (23, 0.3), (21, 0.3), (23, 0.3), (22, 0.3)];

fn seq_len(s: Seq) -> f32 {
    s.iter().map(|x| x.1).sum()
}
fn seq_at(s: Seq, t: f32) -> usize {
    let mut acc = 0.0;
    for &(f, d) in s {
        acc += d;
        if t < acc {
            return f;
        }
    }
    s[s.len() - 1].0
}

// ------------------------------------------------------------------ tuning (source px)
const WALK: f32 = 170.0; // px/s
const RUN_SPEED: f32 = 520.0;
const STRIDE: f32 = 120.0; // distance covered by one 4-frame run cycle
const GRAV: f32 = 2600.0;
const JUMP_MAX: f32 = 480.0; // highest apex the cat can reach

// ------------------------------------------------------------------ public types
#[derive(Clone, Copy)]
pub struct Env {
    pub left: f32,
    pub right: f32,
    /// y of the floor (top of the taskbar or panel)
    pub ground: f32,
    pub top: f32,
}

#[derive(Clone, Copy)]
pub struct Cursor {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub frame: usize,
    pub flip: bool,
    pub dx: f32,
    pub ysc: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Heart,
    #[allow(dead_code)] // the nap sprites carry their own "z"s; kept for future use
    Z,
    Bang,
}

#[derive(Clone, Copy)]
pub struct Particle {
    pub kind: Kind,
    pub ox: f32,
    pub oy: f32,
    pub life: f32,
    pub max: f32,
    vy: f32,
    seed: f32,
}

impl Particle {
    #[cfg(test)]
    pub fn test(kind: Kind, ox: f32, oy: f32) -> Particle {
        Particle { kind, ox, oy, life: 1.0, max: 1.0, vy: 0.0, seed: 0.0 }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum S {
    Sit,
    Stand,
    Walk,
    Run,
    Chase,
    Crouch,
    Air,
    Land,
    Play,
    Groom,
    Stretch,
    Look,
    Settle,
    Sleep,
    Wake,
    Purr,
    Held,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LandNext {
    Decide,
    Chase,
    Startled,
}

// ------------------------------------------------------------------ tiny RNG
pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15 | 1)
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn f(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
    fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f()
    }
    fn chance(&mut self, p: f32) -> bool {
        self.f() < p
    }
    fn pick(&mut self, w: &[f32]) -> usize {
        let total: f32 = w.iter().sum();
        let mut r = self.f() * total;
        for (i, &x) in w.iter().enumerate() {
            if r < x {
                return i;
            }
            r -= x;
        }
        w.len() - 1
    }
}

// ------------------------------------------------------------------ the cat
pub struct Pet {
    /// feet position (x = body centre, y = paws) in screen pixels
    pub x: f32,
    pub y: f32,
    pub facing: f32,
    pub follow: bool,
    /// may the cat nap at all?
    pub nap_enabled: bool,
    /// once asleep, stay asleep until the user wakes the cat
    pub nap_forever: bool,
    pub particles: Vec<Particle>,

    k: f32,
    cw: f32,  // scaled sprite cell width (px)
    chh: f32, // scaled sprite cell height (px)
    env: Env,
    vx: f32,
    vy: f32,

    st: S,
    t: f32,
    dur: f32,
    after: Option<S>,
    ready: bool, // on all four paws (vs. sitting / lying)
    land_next: LandNext,
    rng: Rng,
    now: f32,

    variant: u8,
    next_blink: f32,
    blink_from: f32,
    next_look: f32,
    look: usize,
    turn_cd: f32,

    phase: f32,
    speed_mul: f32,
    jump_tx: f32,
    jump_h: f32,

    chase_t: f32,
    chase_cool: f32,
    forced: bool,
    pounces: u32,

    cur: (f32, f32),
    cur_idle: f32,
    cur_anchor: (f32, f32), // where the cursor last "moved" from
    cur_act: f32,

    sleepiness: f32,
    streak: u32,
    last_click: f32,

    gdx: f32,
    gdy: f32,
    hvx: f32,
    hvy: f32,
    emit: f32,
}

impl Pet {
    pub fn new(k: f32, cw: f32, chh: f32, seed: u64, env: &Env) -> Pet {
        let mut p = Pet {
            x: 0.0,
            y: 0.0,
            facing: 1.0,
            follow: true,
            nap_enabled: true,
            nap_forever: true,
            particles: Vec::new(),
            k,
            cw,
            chh,
            env: *env,
            vx: 0.0,
            vy: 0.0,
            st: S::Sit,
            t: 0.0,
            dur: 1.0,
            after: None,
            ready: false,
            land_next: LandNext::Decide,
            rng: Rng::new(seed),
            now: 0.0,
            variant: 0,
            next_blink: 2.0,
            blink_from: -9.0,
            next_look: 1.0,
            look: 0,
            turn_cd: 0.0,
            phase: 0.0,
            speed_mul: 1.0,
            jump_tx: 0.0,
            jump_h: 0.0,
            chase_t: 0.0,
            chase_cool: 6.0,
            forced: false,
            pounces: 0,
            cur: (0.0, 0.0),
            cur_idle: 0.0,
            cur_anchor: (0.0, 0.0),
            cur_act: 0.0,
            sleepiness: 0.0,
            streak: 0,
            last_click: -99.0,
            gdx: 0.0,
            gdy: 0.0,
            hvx: 0.0,
            hvy: 0.0,
            emit: 0.0,
        };
        // drop in from above the floor
        let (minx, maxx) = p.bounds();
        p.x = p.rng.range(minx, maxx.max(minx + 1.0));
        p.y = env.ground - 260.0 * k;
        p.facing = if p.rng.chance(0.5) { 1.0 } else { -1.0 };
        p.land_next = LandNext::Decide;
        p.enter(S::Air);
        p
    }

    pub fn set_scale(&mut self, k: f32, cw: f32, chh: f32) {
        self.k = k;
        self.cw = cw;
        self.chh = chh;
        self.particles.clear();
    }

    #[allow(dead_code)]
    pub fn state(&self) -> S {
        self.st
    }

    /// Should the platform tick at display rate (true) or relax to ~20 fps (false)?
    pub fn fast(&self) -> bool {
        matches!(self.st, S::Walk | S::Run | S::Chase | S::Crouch | S::Air | S::Land | S::Play | S::Held | S::Purr)
    }

    fn bounds(&self) -> (f32, f32) {
        let m = 0.36 * self.cw;
        (self.env.left + m, (self.env.right - m).max(self.env.left + m))
    }

    fn cat_h(&self) -> f32 {
        0.9 * self.chh
    }

    // -------------------------------------------------------------- frame selection
    pub fn pose(&self) -> Pose {
        let mut dx = 0.0;
        let mut ysc = 1.0;
        let frame = match self.st {
            S::Sit => self.sit_frame(),
            S::Stand => STAND,
            S::Walk | S::Run | S::Chase => RUN[(self.phase as usize) & 3],
            S::Crouch => {
                dx = (self.t * 52.0).sin() * 2.2 * self.k; // butt wiggle
                CROUCH
            }
            S::Air => {
                if self.vy < 0.0 {
                    AIR
                } else {
                    PAW
                }
            }
            S::Land => PAW,
            S::Play => {
                if ((self.t * 5.5) as usize) % 2 == 0 {
                    PAW
                } else {
                    CROUCH
                }
            }
            S::Groom => seq_at(GROOM, self.t % seq_len(GROOM)),
            S::Stretch => seq_at(STRETCH, self.t),
            S::Look => BACK,
            S::Settle => seq_at(SETTLE, self.t),
            S::Sleep => SLEEP0 + ((self.t / SLEEP_FRAME_TIME) as usize) % SLEEP_N,
            S::Wake => seq_at(WAKE, self.t),
            S::Purr => {
                ysc = 1.0 + 0.012 * (self.t * 46.0).sin(); // purr tremor
                if self.dur - self.t < 0.35 {
                    9
                } else {
                    BLINK_B
                }
            }
            S::Held => AIR,
        };
        Pose { frame, flip: self.facing < 0.0, dx, ysc }
    }

    fn sit_frame(&self) -> usize {
        let blinking = self.t >= self.blink_from && self.t < self.blink_from + 0.16;
        if self.variant == 0 {
            if blinking {
                BLINK_A
            } else {
                SIT_A[self.look % 3]
            }
        } else if blinking {
            BLINK_B
        } else {
            SIT_B[self.look % 2]
        }
    }

    // -------------------------------------------------------------- state entry
    fn enter(&mut self, s: S) {
        self.st = s;
        if s != S::Stand {
            self.after = None; // whatever interrupted us cancels the old plan
        }
        self.t = 0.0;
        self.emit = 0.0;
        let (minx, maxx) = self.bounds();
        self.ready =
            matches!(s, S::Stand | S::Walk | S::Run | S::Chase | S::Crouch | S::Air | S::Land | S::Play | S::Held);
        match s {
            S::Sit => {
                self.variant = if self.rng.chance(0.5) { 0 } else { 1 };
                self.look = 0;
                self.next_blink = self.rng.range(1.0, 3.0);
                self.blink_from = -9.0;
                self.next_look = self.rng.range(1.0, 2.5);
                self.dur = self.rng.range(3.0, 9.0);
            }
            S::Stand => self.dur = 0.14,
            S::Walk | S::Run => {
                let mid = 0.5 * (minx + maxx);
                let edge = (self.x - minx).min(maxx - self.x);
                self.facing = if edge < 0.15 * (maxx - minx) {
                    if self.x < mid {
                        1.0
                    } else {
                        -1.0
                    }
                } else if self.rng.chance(0.5) {
                    1.0
                } else {
                    -1.0
                };
                self.speed_mul = 1.0;
                self.dur = if s == S::Walk { self.rng.range(2.0, 6.0) } else { self.rng.range(0.9, 2.4) };
            }
            S::Chase => {}
            S::Crouch => self.dur = 0.3,
            S::Land => self.dur = 0.12,
            S::Play => self.dur = self.rng.range(1.6, 3.2),
            S::Groom => self.dur = seq_len(GROOM) * if self.rng.chance(0.4) { 2.0 } else { 1.0 },
            S::Stretch => self.dur = seq_len(STRETCH),
            S::Look => self.dur = self.rng.range(1.5, 3.0),
            S::Settle => {
                self.facing = 1.0; // the nap sprites (with their "z"s) only exist facing right
                self.dur = seq_len(SETTLE);
            }
            S::Sleep => self.dur = self.rng.range(20.0, 60.0),
            S::Wake => self.dur = seq_len(WAKE),
            S::Purr => self.dur = self.rng.range(2.0, 3.2),
            S::Air | S::Held => {}
        }
    }

    /// Enter `s`, passing through a short standing pose first if the cat is sitting/lying.
    fn go(&mut self, s: S) {
        if matches!(s, S::Walk | S::Run | S::Chase) && !self.ready {
            self.after = Some(s);
            self.enter(S::Stand);
        } else {
            self.enter(s);
        }
    }

    fn decide(&mut self) {
        if self.chase_wanted(1.0) && self.rng.chance(0.5) {
            self.start_chase(false);
            return;
        }
        let w = [
            3.0,
            1.0,
            2.2,
            1.6,
            1.0,
            0.8,
            0.9,
            if self.nap_enabled { 0.05 + 0.9 * self.sleepiness * self.sleepiness } else { 0.0 },
        ];
        match self.rng.pick(&w) {
            0 => self.go(S::Walk),
            1 => self.go(S::Run),
            2 => self.enter(S::Sit),
            3 => self.enter(S::Groom),
            4 => self.enter(S::Stretch),
            5 => self.enter(S::Look),
            6 => self.hop(),
            _ => {
                if self.ready {
                    self.after = Some(S::Settle);
                    self.enter(S::Stand);
                } else {
                    self.enter(S::Settle);
                }
            }
        }
    }

    fn hop(&mut self) {
        let (minx, maxx) = self.bounds();
        self.enter(S::Crouch);
        self.jump_tx = (self.x + self.facing * self.rng.range(90.0, 230.0) * self.k).clamp(minx, maxx);
        self.jump_h = self.rng.range(60.0, 120.0) * self.k;
        self.land_next = LandNext::Decide;
    }

    // -------------------------------------------------------------- chasing
    fn cursor_in_env(&self) -> bool {
        self.cur.0 > self.env.left
            && self.cur.0 < self.env.right
            && self.cur.1 > self.env.top
            && self.cur.1 < self.env.ground + 4.0 * self.k
    }

    /// Is the cursor interesting enough (moving, far enough away) to start chasing it?
    fn chase_wanted(&self, min_dist_cw: f32) -> bool {
        self.follow
            && self.chase_cool <= 0.0
            && self.cursor_in_env()
            && self.cur_idle < 1.0
            && (self.cur.0 - self.x).abs() > min_dist_cw * self.cw
    }

    fn start_chase(&mut self, forced: bool) {
        self.forced = forced;
        self.chase_t = 0.0;
        self.pounces = 0;
        self.go(S::Chase);
    }

    fn end_chase(&mut self) {
        self.chase_cool = self.rng.range(10.0, 25.0);
        self.forced = false;
        self.after = Some(S::Sit);
        self.enter(S::Stand);
    }

    fn arrive(&mut self) {
        let dh = self.env.ground - self.cur.1; // how far above the floor the cursor is
        let ch = self.cat_h();
        if dh > 0.5 * ch {
            self.pounces += 1;
            if self.pounces > 4 && dh > JUMP_MAX * self.k + 0.5 * ch {
                self.end_chase(); // out of reach - cat gives up with dignity
                return;
            }
            self.enter(S::Crouch);
            self.dur = self.rng.range(0.35, 0.7);
            self.jump_tx = self.cur.0;
            self.jump_h = (dh + 0.2 * ch).min(JUMP_MAX * self.k);
            self.land_next = LandNext::Chase;
        } else {
            self.enter(S::Play);
        }
    }

    fn launch(&mut self) {
        let (minx, maxx) = self.bounds();
        let g = GRAV * self.k;
        let h = self.jump_h.max(20.0 * self.k);
        let vy = (2.0 * g * h).sqrt();
        let ta = vy / g;
        let tx = self.jump_tx.clamp(minx, maxx);
        self.vx = ((tx - self.x) / ta).clamp(-700.0 * self.k, 700.0 * self.k);
        if self.vx.abs() > 5.0 {
            self.facing = self.vx.signum();
        }
        self.vy = -vy;
        self.enter(S::Air);
    }

    // -------------------------------------------------------------- user interaction
    pub fn click(&mut self) {
        if self.st == S::Held {
            return;
        }
        let gap = self.now - self.last_click;
        self.last_click = self.now;
        self.streak = if gap < 1.2 { self.streak + 1 } else { 1 };
        match self.st {
            S::Sleep | S::Settle | S::Wake => self.startle(LandNext::Startled),
            S::Air | S::Crouch | S::Land => self.hearts(2),
            _ => {
                if self.st == S::Chase {
                    self.chase_cool = self.rng.range(5.0, 10.0);
                    self.forced = false;
                }
                if self.streak >= 5 {
                    // too many pokes: bolt!
                    self.facing = if self.cur.0 < self.x { 1.0 } else { -1.0 };
                    self.enter(S::Run);
                    self.speed_mul = 1.25;
                    self.dur = 1.6;
                    self.streak = 0;
                    self.spawn(Kind::Bang, 0.1);
                } else if self.rng.chance(0.28) {
                    self.hop();
                    self.hearts(3);
                } else if self.ready {
                    self.after = Some(S::Purr);
                    self.enter(S::Stand);
                } else {
                    self.enter(S::Purr);
                }
            }
        }
    }

    fn startle(&mut self, next: LandNext) {
        self.vy = -520.0 * self.k;
        self.vx = 0.0;
        self.land_next = next;
        self.sleepiness = 0.0; // wide awake now
        self.enter(S::Air);
        self.spawn(Kind::Bang, 0.1);
    }

    pub fn grab(&mut self, cur: &Cursor) {
        self.gdx = self.x - cur.x;
        self.gdy = self.y - cur.y;
        self.hvx = 0.0;
        self.hvy = 0.0;
        self.after = None;
        self.enter(S::Held);
    }

    pub fn release(&mut self) {
        if self.st != S::Held {
            return;
        }
        let lim = 1400.0 * self.k;
        self.vx = (self.hvx * 0.8).clamp(-lim, lim);
        self.vy = (self.hvy * 0.8).clamp(-lim, lim);
        self.land_next = LandNext::Decide;
        self.enter(S::Air);
    }

    /// True while the cat is lying down / sleeping (so the menu can offer "Wake up").
    pub fn is_asleep(&self) -> bool {
        matches!(self.st, S::Settle | S::Sleep)
    }

    /// Gently wake the cat (tray menu, or napping was switched off): stretch, then carry on.
    pub fn wake_up(&mut self) {
        if matches!(self.st, S::Settle | S::Sleep) {
            self.sleepiness = 0.0;
            self.enter(S::Wake);
        }
    }

    /// "Come here!" from the tray menu.
    pub fn call(&mut self) {
        if matches!(self.st, S::Held) {
            return;
        }
        match self.st {
            S::Sleep | S::Settle | S::Wake => {
                self.startle(LandNext::Chase);
                self.forced = true;
                self.chase_t = 0.0;
                self.pounces = 0;
            }
            S::Air | S::Crouch | S::Land => {
                self.land_next = LandNext::Chase;
                self.forced = true;
                self.chase_t = 0.0;
                self.pounces = 0;
            }
            _ => self.start_chase(true),
        }
    }

    pub fn sleep_now(&mut self) {
        if !self.nap_enabled {
            return;
        }
        if matches!(self.st, S::Sleep | S::Settle | S::Wake | S::Held | S::Air | S::Crouch | S::Land) {
            return;
        }
        if self.ready {
            self.after = Some(S::Settle);
            self.enter(S::Stand);
        } else {
            self.enter(S::Settle);
        }
    }

    // -------------------------------------------------------------- particles
    fn spawn(&mut self, kind: Kind, jitter: f32) {
        let k = self.k;
        let (ox, oy, vy, life) = match kind {
            Kind::Heart => (
                self.facing * 0.10 * self.cw + self.rng.range(-jitter, jitter) * self.cw,
                0.86 * self.chh,
                62.0 * k,
                1.25,
            ),
            Kind::Z => (self.facing * 0.24 * self.cw, 0.42 * self.chh, 24.0 * k, 2.7),
            Kind::Bang => (self.facing * 0.12 * self.cw, 0.98 * self.chh, 0.0, 0.7),
        };
        let seed = self.rng.range(0.0, std::f32::consts::TAU);
        if self.particles.len() < 24 {
            self.particles.push(Particle { kind, ox, oy, life, max: life, vy, seed });
        }
    }

    fn hearts(&mut self, n: usize) {
        for _ in 0..n {
            self.spawn(Kind::Heart, 0.14);
        }
    }

    fn update_particles(&mut self, dt: f32) {
        let k = self.k;
        for p in self.particles.iter_mut() {
            p.life -= dt;
            p.oy += p.vy * dt;
            if p.kind != Kind::Bang {
                p.ox += (p.seed + p.life * 3.0).sin() * 9.0 * k * dt;
            }
        }
        self.particles.retain(|p| p.life > 0.0);
    }

    // -------------------------------------------------------------- the main update
    pub fn update(&mut self, dt: f32, env: &Env, cur: &Cursor) {
        let dt = dt.clamp(0.0, 0.1);
        self.env = *env;
        self.now += dt;
        self.t += dt;
        self.chase_cool = (self.chase_cool - dt).max(0.0);
        self.turn_cd = (self.turn_cd - dt).max(0.0);

        let d = ((cur.x - self.cur.0).powi(2) + (cur.y - self.cur.1).powi(2)).sqrt();
        self.cur = (cur.x, cur.y);
        // measured from an anchor, not per frame: at 144+ Hz a slow cursor moves < 2 px a frame
        let (ax, ay) = self.cur_anchor;
        if (cur.x - ax).hypot(cur.y - ay) > 2.0 {
            self.cur_anchor = self.cur;
            self.cur_idle = 0.0;
        } else {
            self.cur_idle += dt;
        }
        self.cur_act = self.cur_act * (-dt).exp() + d;

        let k = self.k;
        let (minx, maxx) = self.bounds();
        if !matches!(self.st, S::Held | S::Air) {
            self.y = env.ground;
            self.x = self.x.clamp(minx, maxx);
        }
        if !matches!(self.st, S::Sleep | S::Settle | S::Wake) {
            self.sleepiness = (self.sleepiness + dt * 0.005).min(4.0);
        }

        match self.st {
            S::Sit => {
                if self.t >= self.next_blink {
                    self.blink_from = self.t;
                    self.next_blink = self.t + self.rng.range(2.2, 5.5);
                }
                if self.t >= self.next_look {
                    self.look = (self.rng.next() % 3) as usize;
                    self.next_look = self.t + self.rng.range(1.2, 3.5);
                }
                // watch the cursor
                if self.cur_idle < 0.4 && self.turn_cd <= 0.0 && (cur.x - self.x).abs() > 0.3 * self.cw {
                    self.facing = (cur.x - self.x).signum();
                    self.turn_cd = 1.5;
                }
                if !self.try_chase(dt) && self.t >= self.dur {
                    self.decide();
                }
            }
            S::Stand => {
                if self.t >= self.dur {
                    match self.after.take() {
                        Some(S::Chase) => self.start_chase(self.forced),
                        Some(s) => self.enter(s),
                        None => self.decide(),
                    }
                }
            }
            S::Walk | S::Run => {
                let base = if self.st == S::Walk { WALK } else { RUN_SPEED };
                let sp = base * k * self.speed_mul;
                self.x += self.facing * sp * dt;
                self.phase += sp * dt / (STRIDE * k);
                let at_edge =
                    (self.x <= minx + 0.5 && self.facing < 0.0) || (self.x >= maxx - 0.5 && self.facing > 0.0);
                if at_edge {
                    if self.st == S::Walk && self.rng.chance(0.5) {
                        self.facing = -self.facing;
                    } else {
                        self.t = self.dur;
                    }
                }
                if self.st == S::Walk && self.try_chase(dt) {
                    return;
                }
                if self.t >= self.dur {
                    if self.st == S::Run && self.rng.chance(0.3) {
                        self.hop();
                    } else {
                        self.enter(S::Stand);
                    }
                }
            }
            S::Chase => {
                self.chase_t += dt;
                let give_up = !self.cursor_in_env()
                    || self.chase_t > 20.0
                    || (!self.forced && (!self.follow || self.cur_idle > 3.5));
                if give_up {
                    self.end_chase();
                    return;
                }
                let dist = (cur.x - self.x).abs();
                let dir = if cur.x >= self.x { 1.0 } else { -1.0 };
                let stop = 0.36 * self.cw;
                if dist > 4.0 {
                    self.facing = dir;
                }
                if dist > stop {
                    let sp = ((dist - stop) * 2.4).clamp(WALK * k, RUN_SPEED * k);
                    self.x += dir * sp * dt;
                    self.phase += sp * dt / (STRIDE * k);
                } else {
                    self.arrive();
                }
            }
            S::Crouch => {
                if self.t >= self.dur {
                    self.launch();
                }
            }
            S::Air => {
                let g = GRAV * k;
                if self.vy > 0.0 {
                    self.vx *= (1.0 - 2.2 * dt).max(0.0);
                }
                self.vy += g * dt;
                self.x += self.vx * dt;
                self.y += self.vy * dt;
                if self.x < minx {
                    self.x = minx;
                    self.vx = self.vx.abs() * 0.3;
                } else if self.x > maxx {
                    self.x = maxx;
                    self.vx = -self.vx.abs() * 0.3;
                }
                let ceil = env.top + self.cat_h();
                if self.y < ceil {
                    self.y = ceil;
                    self.vy = self.vy.max(0.0);
                }
                if self.y >= env.ground && self.vy > 0.0 {
                    self.y = env.ground;
                    self.vx = 0.0;
                    self.vy = 0.0;
                    self.enter(S::Land);
                }
            }
            S::Land => {
                if self.t >= self.dur {
                    match self.land_next {
                        LandNext::Decide => self.decide(),
                        LandNext::Chase => {
                            if self.forced || (self.follow && self.cursor_in_env()) {
                                self.enter(S::Chase);
                            } else {
                                self.end_chase();
                            }
                        }
                        LandNext::Startled => {}
                    }
                    if self.land_next == LandNext::Startled {
                        self.enter(S::Sit);
                        self.variant = 1;
                        self.look = 0;
                        self.dur = 2.2;
                        self.sleepiness = 0.6;
                    }
                    self.land_next = LandNext::Decide;
                }
            }
            S::Play => {
                let dist = (cur.x - self.x).abs();
                if dist > 4.0 {
                    self.facing = if cur.x >= self.x { 1.0 } else { -1.0 };
                }
                if dist > 0.36 * self.cw * 1.6 {
                    self.enter(S::Chase);
                } else if self.t >= self.dur {
                    if self.forced || self.cur_idle > 1.0 || self.rng.chance(0.4) {
                        self.end_chase();
                    } else {
                        self.dur += 1.5;
                    }
                }
            }
            S::Groom | S::Look => {
                if !self.try_chase(dt) && self.t >= self.dur {
                    self.decide();
                }
            }
            S::Stretch => {
                if self.t >= self.dur {
                    self.enter(S::Sit);
                    self.dur = self.rng.range(2.0, 5.0);
                }
            }
            S::Settle => {
                if self.t >= self.dur {
                    self.enter(S::Sleep);
                }
            }
            S::Sleep => {
                if (!self.nap_forever && self.t >= self.dur) || !self.nap_enabled {
                    self.wake_up();
                }
            }
            S::Wake => {
                if self.t >= self.dur {
                    self.enter(S::Stretch);
                    self.t = STRETCH[0].1; // skip the "standing up" frame, we're already low
                }
            }
            S::Purr => {
                self.emit += dt;
                if self.emit >= 0.34 && self.t < self.dur - 0.3 {
                    self.emit = 0.0;
                    self.spawn(Kind::Heart, 0.14);
                }
                if self.t >= self.dur {
                    self.enter(S::Sit);
                    self.variant = 1;
                    self.dur = self.rng.range(2.0, 4.0);
                }
            }
            S::Held => {
                let nx = (cur.x + self.gdx).clamp(minx, maxx);
                let ny = (cur.y + self.gdy).max(env.top + self.cat_h()).min(env.ground);
                let idt = dt.max(1e-3);
                let blend = 1.0 - 0.65f32.powf(idt * 60.0); // 0.35 per frame at 60 Hz
                self.hvx += ((nx - self.x) / idt - self.hvx) * blend;
                self.hvy += ((ny - self.y) / idt - self.hvy) * blend;
                self.x = nx;
                self.y = ny;
                if self.hvx.abs() > 40.0 * k {
                    self.facing = self.hvx.signum();
                }
            }
        }
        self.update_particles(dt);
    }

    /// Per-frame check: should a lively cursor pull the cat into a chase?
    fn try_chase(&mut self, dt: f32) -> bool {
        if self.cur_act > 600.0 * self.k && self.chase_wanted(0.9) && self.rng.chance(1.0 - (-0.8 * dt).exp()) {
            self.start_chase(false);
            return true;
        }
        false
    }
}

// ====================================================================== tests
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env() -> Env {
        Env { left: 0.0, right: 1920.0, ground: 1032.0, top: 0.0 }
    }

    /// Simulates hours of life with a wandering, sometimes-idle cursor plus random user abuse
    /// and checks the invariants the platform layer relies on.
    #[test]
    fn long_simulation_stays_sane() {
        let e = env();
        let mut pet = Pet::new(0.5, 116.0, 116.0, 12345, &e);
        let mut rng = Rng::new(999);
        let (mut cx, mut cy) = (900.0f32, 500.0f32);
        let (mut tx, mut ty) = (cx, cy);
        let mut time_in: HashMap<String, f32> = HashMap::new();
        let dt = 1.0 / 60.0;
        let steps = 60 * 3600 * 3; // three hours
        let mut chases = 0;
        let mut was_chase = false;
        for i in 0..steps {
            // cursor: wander towards random targets, with long idle stretches
            if i % (60 * 7) == 0 && rng.chance(0.6) {
                tx = rng.range(0.0, 1920.0);
                ty = rng.range(100.0, 1080.0);
            }
            cx += (tx - cx) * 0.08;
            cy += (ty - cy) * 0.08;
            // random user interactions
            if rng.chance(0.0004) {
                pet.click();
            }
            if rng.chance(0.0001) {
                pet.call();
            }
            if rng.chance(0.0001) {
                pet.sleep_now();
            }
            if rng.chance(0.00005) {
                pet.grab(&Cursor { x: pet.x, y: pet.y - 50.0 });
            }
            if pet.state() == S::Held && rng.chance(0.02) {
                pet.release();
            }

            pet.update(dt, &e, &Cursor { x: cx, y: cy });

            assert!(pet.x.is_finite() && pet.y.is_finite(), "NaN position at step {i}");
            assert!(pet.x >= e.left && pet.x <= e.right, "x escaped: {}", pet.x);
            assert!(pet.y <= e.ground + 0.01, "fell through the floor: {}", pet.y);
            assert!(pet.y >= e.top - 1.0, "left through the ceiling: {}", pet.y);
            let p = pet.pose();
            assert!(p.frame < 44 && p.ysc.is_finite());
            *time_in.entry(format!("{:?}", pet.state())).or_default() += dt;
            let c = pet.state() == S::Chase;
            if c && !was_chase {
                chases += 1;
            }
            was_chase = c;
        }
        let mut v: Vec<_> = time_in.into_iter().collect();
        v.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
        let total: f32 = v.iter().map(|x| x.1).sum();
        println!("--- 3 simulated hours, {chases} chases ---");
        for (s, t) in &v {
            println!("{:8} {:5.1}%", s, 100.0 * t / total);
        }
        for s in ["Sit", "Walk", "Run", "Sleep", "Groom", "Stretch", "Chase", "Air", "Purr", "Look"] {
            assert!(v.iter().any(|(n, _)| n == s), "never entered {s}");
        }
    }

    #[test]
    fn chases_a_moving_cursor_and_pounces_on_high_one() {
        let e = env();
        let mut pet = Pet::new(0.5, 116.0, 116.0, 7, &e);
        pet.chase_cool = 0.0;
        // let it land first
        for _ in 0..120 {
            pet.update(1.0 / 60.0, &e, &Cursor { x: 1500.0, y: 300.0 });
        }
        pet.x = 200.0;
        let mut jumped = false;
        let mut reached = false;
        let mut cx = 1400.0;
        for i in 0..60 * 25 {
            cx += if i % 4 == 0 { 3.0 } else { -2.0 } * 0.0 + (i as f32 * 0.1).sin() * 6.0;
            pet.update(1.0 / 60.0, &e, &Cursor { x: cx, y: 800.0 - (i as f32 * 0.5).min(200.0) });
            if i < 5 {
                pet.call();
            }
            if pet.state() == S::Air {
                jumped = true;
            }
            if (pet.x - cx).abs() < 80.0 {
                reached = true;
            }
        }
        assert!(reached, "cat never reached the cursor");
        assert!(jumped, "cat never pounced on the raised cursor");
    }

    #[test]
    fn nap_lasts_until_woken_and_can_be_disabled() {
        let e = env();
        let c = Cursor { x: 0.0, y: 0.0 };
        let mut pet = Pet::new(0.5, 116.0, 116.0, 11, &e);
        for _ in 0..120 {
            pet.update(1.0 / 60.0, &e, &c);
        }
        pet.sleep_now();
        for _ in 0..60 * 60 * 20 {
            pet.update(1.0 / 60.0, &e, &c);
        } // 20 minutes
        assert_eq!(pet.state(), S::Sleep, "should still be asleep");
        pet.wake_up();
        for _ in 0..60 * 8 {
            pet.update(1.0 / 60.0, &e, &c);
        }
        assert!(!pet.is_asleep(), "should be awake after wake_up");
        // switch napping off: it never naps again, and sleep_now is ignored
        pet.nap_enabled = false;
        pet.sleep_now();
        let mut slept = false;
        for _ in 0..60 * 3600 {
            pet.update(1.0 / 60.0, &e, &c);
            if pet.is_asleep() {
                slept = true;
            }
        }
        assert!(!slept, "napping is disabled");
        // disabling while asleep wakes the cat
        pet.nap_enabled = true;
        pet.sleep_now();
        for _ in 0..60 * 12 {
            pet.update(1.0 / 60.0, &e, &c);
        }
        assert_eq!(pet.state(), S::Sleep);
        pet.nap_enabled = false;
        for _ in 0..60 {
            pet.update(1.0 / 60.0, &e, &c);
        }
        assert!(!pet.is_asleep());
    }

    #[test]
    fn click_wakes_sleeping_cat_and_drag_drop_lands() {
        let e = env();
        let mut pet = Pet::new(0.5, 116.0, 116.0, 3, &e);
        for _ in 0..120 {
            pet.update(1.0 / 60.0, &e, &Cursor { x: 0.0, y: 0.0 });
        }
        pet.sleep_now();
        for _ in 0..60 * 12 {
            pet.update(1.0 / 60.0, &e, &Cursor { x: 0.0, y: 0.0 });
        }
        assert_eq!(pet.state(), S::Sleep);
        pet.click();
        assert_eq!(pet.state(), S::Air, "should be startled");
        for _ in 0..180 {
            pet.update(1.0 / 60.0, &e, &Cursor { x: 0.0, y: 0.0 });
        }
        assert_ne!(pet.state(), S::Sleep);
        // pick up, carry high, drop
        let c = Cursor { x: 800.0, y: 400.0 };
        pet.grab(&c);
        for _ in 0..30 {
            pet.update(1.0 / 60.0, &e, &c);
        }
        assert_eq!(pet.state(), S::Held);
        pet.release();
        // she may hop again right after landing, so check the floor at the moment she lands
        let mut landed = false;
        for _ in 0..240 {
            pet.update(1.0 / 60.0, &e, &c);
            if pet.state() == S::Land {
                assert!((pet.y - e.ground).abs() < 0.01, "cat should be back on the floor");
                landed = true;
                break;
            }
        }
        assert!(landed, "cat never landed after being dropped");
    }

    const DT: f32 = 1.0 / 60.0;
    const AWAY: Cursor = Cursor { x: 0.0, y: 0.0 };

    fn run(pet: &mut Pet, secs: f32, dt: f32, c: Cursor) {
        for _ in 0..(secs / dt).round() as usize {
            pet.update(dt, &env(), &c);
        }
    }

    #[test]
    fn poked_awake_cat_sits_up_and_is_no_longer_sleepy() {
        let mut pet = Pet::new(0.5, 116.0, 116.0, 3, &env());
        run(&mut pet, 2.0, DT, AWAY);
        pet.sleep_now();
        run(&mut pet, 12.0, DT, AWAY);
        pet.sleepiness = 4.0;
        pet.click();
        while matches!(pet.st, S::Air | S::Land) {
            pet.update(DT, &env(), &AWAY);
        }
        assert_eq!(pet.st, S::Sit);
        assert!(pet.sleepiness < 1.0, "would doze straight off again: {}", pet.sleepiness);
    }

    #[test]
    fn interrupted_plan_is_forgotten() {
        let mut pet = Pet::new(0.5, 116.0, 116.0, 3, &env());
        run(&mut pet, 2.0, DT, AWAY);
        pet.enter(S::Sit);
        pet.go(S::Walk); // stands up first, remembering to walk
        pet.enter(S::Crouch);
        assert!(pet.after.is_none(), "stale follow-up action left behind");
    }

    #[test]
    fn slow_cursor_is_not_idle_at_high_refresh_rates() {
        let mut pet = Pet::new(0.5, 116.0, 116.0, 3, &env());
        let dt = 1.0 / 240.0;
        for i in 0..480 {
            pet.update(dt, &env(), &Cursor { x: 100.0 + i as f32, y: 500.0 }); // 240 px/s
        }
        assert!(pet.cur_idle < 0.1, "moving cursor seen as idle for {} s", pet.cur_idle);
    }

    #[test]
    fn huge_cat_on_a_tiny_work_area_does_not_panic() {
        let e = Env { left: 0.0, right: 800.0, ground: 500.0, top: 0.0 };
        let mut pet = Pet::new(3.0, 696.0, 693.0, 3, &e);
        pet.grab(&AWAY);
        pet.update(DT, &e, &AWAY);
    }
}
