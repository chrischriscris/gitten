//! The pill behind the selected tab, wherever tabs are: the desk strip and
//! every segmented control (`ui::segmented`). How its edges travel, and what
//! outline it takes while they do.
//!
//! The pill is the selected tab's own rect plus four displacements: each
//! side edge follows its target on a fast spring and on a slow one, and is
//! drawn at whichever lies further out. So the leading edge arrives first,
//! the trailing edge lags, and the lag is the stretch that shapes the ends:
//! the trailing one tapers to a blunt nose, the other one rounds out. No
//! travel direction is kept anywhere; it falls out of the lags.
//!
//! The springs are stepped here, not by Rune's layout motion: a commit no
//! input caused (a read landing) applies a changed frame at once, which
//! landed the pill mid-flight. The values reach the paint through
//! [`Live`] offsets, so a flight costs no view rebuild, and the pill is
//! measured against the tab as it is presented, so a resize or a tab
//! closing never leaves it behind.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use rune::shape::Path;
use rune::{Live, Spring};

use crate::tokens::motion;

/// A side edge's displacement from where it is going, and its speed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Motion {
    d: f32,
    v: f32,
}

impl Motion {
    /// The damped spring `t` seconds on, toward zero. `spring` is read as
    /// response and damping, `0 <= bounce < 1`.
    fn after(self, spring: Spring, t: f32) -> Motion {
        if t <= 0.0 {
            return self;
        }
        let w = std::f32::consts::TAU / spring.duration;
        let z = 1.0 - spring.bounce;
        let decay = (-z * w * t).exp();
        if z >= 0.999 {
            let b = self.v + w * self.d;
            return Motion {
                d: (self.d + b * t) * decay,
                v: (self.v - w * b * t) * decay,
            };
        }
        let wd = w * (1.0 - z * z).sqrt();
        let (sin, cos) = (wd * t).sin_cos();
        Motion {
            d: decay * (self.d * cos + (self.v + z * w * self.d) / wd * sin),
            v: decay * (self.v * cos - (z * w * self.v + w * w * self.d) / wd * sin),
        }
    }

    fn still(self) -> bool {
        self.d.abs() < 0.1 && self.v.abs() < 2.0
    }
}

/// Left and right edge, each on the fast and the slow spring, in the order
/// `[left fast, left slow, right fast, right slow]`.
const SPRINGS: [Spring; 4] = [
    motion::TAB_PILL_LEAD,
    motion::TAB_PILL_TRAIL,
    motion::TAB_PILL_LEAD,
    motion::TAB_PILL_TRAIL,
];

#[derive(Default)]
struct Flight {
    /// The tab the pill is on, and where that tab was last laid out.
    key: Option<String>,
    rect: [f32; 4],
    /// The motion as of the last retarget, and the time flown since.
    start: [Motion; 4],
    elapsed: f32,
    /// How long each spring still waited when it was retargeted.
    wait: [f32; 4],
    moving: bool,
    /// The clock at the last tick.
    seen: f64,
}

impl Flight {
    fn now(&self) -> [Motion; 4] {
        std::array::from_fn(|i| self.start[i].after(SPRINGS[i], self.elapsed - self.wait[i]))
    }
}

pub struct TabPill {
    flight: RefCell<Flight>,
    /// The four displacements, `[x, 0]`, as offsets on unseen markers the
    /// pill's outline is built from.
    live: [Live<[f32; 2]>; 4],
}

impl Default for TabPill {
    fn default() -> Self {
        TabPill {
            flight: Default::default(),
            live: std::array::from_fn(|_| Live::new([0.0, 0.0])),
        }
    }
}

impl TabPill {
    pub fn live(&self) -> &[Live<[f32; 2]>; 4] {
        &self.live
    }

    /// The view's word on where the pill belongs. A new `key` flies from
    /// wherever the pill is drawn to the new tab, keeping its speed; the
    /// same tab moving carries the pill with it. `land` skips the flight.
    /// Returns the tab to draw the pill on: `key`, except while `rect` is
    /// `None` for a tab just opened and not laid out, when the pill waits
    /// on the one it was on.
    pub fn aim(&self, key: &str, rect: Option<[f32; 4]>, land: bool) -> String {
        let mut f = self.flight.borrow_mut();
        let Some(rect) = rect else {
            return f.key.clone().unwrap_or_else(|| key.to_string());
        };
        if land {
            f.start = Default::default();
            f.moving = false;
        } else if f.key.as_deref().is_some_and(|k| k != key) {
            let at = f.now();
            // From rest the edges set off a beat after the press, the
            // slow one later still, as in the recording. Already moving,
            // they turn at once.
            f.wait = if f.moving {
                [0.0; 4]
            } else {
                let (lead, trail) = (motion::TAB_PILL_DELAY, motion::TAB_PILL_TRAIL_DELAY);
                [lead, trail, lead, trail]
            };
            f.elapsed = 0.0;
            let left = f.rect[0] - rect[0];
            let right = f.rect[0] + f.rect[2] - rect[0] - rect[2];
            f.start = std::array::from_fn(|i| Motion {
                d: at[i].d + if i < 2 { left } else { right },
                v: at[i].v,
            });
            f.moving = true;
        }
        if f.key.as_deref() != Some(key) {
            f.key = Some(key.to_string());
        }
        f.rect = rect;
        self.publish(&f);
        key.to_string()
    }

    /// No pill: the next one appears on its tab.
    pub fn hide(&self) {
        let mut f = self.flight.borrow_mut();
        let seen = f.seen;
        *f = Flight {
            seen,
            ..Flight::default()
        };
        self.publish(&f);
    }

    /// Steps the flight to `now`. True while it is moving. A frame that
    /// comes late slows the flight rather than jumping it.
    pub fn tick(&self, now: f64) -> bool {
        let mut f = self.flight.borrow_mut();
        let dt = ((now - f.seen) as f32).clamp(0.0, motion::TAB_PILL_MAX_STEP);
        f.seen = now;
        if !f.moving {
            return false;
        }
        f.elapsed += dt;
        if f.elapsed > motion::TAB_PILL_TRAIL_DELAY && f.now().iter().all(|m| m.still()) {
            f.start = Default::default();
            f.moving = false;
        }
        self.publish(&f);
        f.moving
    }

    fn publish(&self, f: &Flight) {
        for (live, m) in self.live.iter().zip(f.now()) {
            live.set([m.d, 0.0]);
        }
    }
}

/// The pills of the segmented controls on screen, by control key. A control
/// is built without a `Cx`, so the view measures them all before it builds
/// any, and a control only says which of its segments is on.
#[derive(Default)]
pub struct Pills {
    controls: RefCell<Vec<Control>>,
    /// Reduced motion, as the view last answered it.
    still: Cell<bool>,
}

struct Control {
    key: String,
    slots: Vec<String>,
    rects: Vec<Option<[f32; 4]>>,
    on: Option<usize>,
    pill: Rc<TabPill>,
    /// Built by the last view, so it may have no layout to measure yet.
    fresh: bool,
}

impl Pills {
    /// Reads where every segment was laid out: `layout` answers a slot's rect
    /// inside its control. A control that left the screen is forgotten, so
    /// coming back it has its pill in place rather than in flight.
    pub fn measure(&self, still: bool, layout: impl Fn(&str, &str) -> Option<[f32; 4]>) {
        self.still.set(still);
        self.controls.borrow_mut().retain_mut(|c| {
            for (rect, slot) in c.rects.iter_mut().zip(&c.slots) {
                *rect = layout(&c.key, slot);
            }
            let fresh = std::mem::take(&mut c.fresh);
            // Where the pill is, before this view says where it goes.
            if let Some(on) = c.on {
                c.pill.aim(&c.slots[on], c.rects[on], still);
            }
            fresh || c.rects.iter().any(Option::is_some)
        });
    }

    /// Sends the pill of the control `key`, of `count` segments, to segment
    /// `on`. Answers the pill and the key of the segment to draw it on.
    pub fn aim(&self, key: &str, count: usize, on: Option<usize>) -> (Rc<TabPill>, Option<String>) {
        let on = on.filter(|&i| i < count);
        let mut controls = self.controls.borrow_mut();
        let at = controls.iter().position(|c| c.key == key);
        let at = at.unwrap_or_else(|| {
            controls.push(Control {
                key: key.to_string(),
                slots: Vec::new(),
                rects: Vec::new(),
                on: None,
                pill: Rc::default(),
                fresh: true,
            });
            controls.len() - 1
        });
        let c = &mut controls[at];
        if c.slots.len() != count {
            // Other segments: the pill starts over on them.
            c.slots = (0..count).map(|i| slot_key(key, i)).collect();
            c.rects = vec![None; count];
            c.fresh = true;
            c.pill.hide();
        }
        c.on = on;
        let slot = match on {
            Some(i) => Some(c.pill.aim(&c.slots[i], c.rects[i], self.still.get())),
            None => {
                c.pill.hide();
                None
            }
        };
        (c.pill.clone(), slot)
    }

    /// Steps every flight to `now`.
    pub fn tick(&self, now: f64) {
        for c in self.controls.borrow().iter() {
            c.pill.tick(now);
        }
    }
}

/// The element key of a control's segment.
pub fn slot_key(key: &str, i: usize) -> String {
    format!("{key}-{i}")
}

/// The pill's side edges and each side's lag, from the tab's own edges and
/// the four displacements.
pub fn edges(left: f32, right: f32, d: [f32; 4]) -> (f32, f32, f32, f32) {
    let l = left + d[0].min(d[1]);
    let r = right + d[2].max(d[3]);
    (l, r, (d[0] - d[1]).max(0.0), (d[3] - d[2]).max(0.0))
}

/// The height the outline tables below were measured at, in pixels.
const MEASURED_H: f32 = 65.0;

/// Depths below the top edge the trailing end was measured at.
const DEPTHS: [f32; 9] = [1.5, 3.5, 5.5, 7.5, 9.5, 11.5, 13.5, 15.5, 17.5];

/// The trailing end by stretch: the stretch, where the curve leaves the
/// top edge, then how far in from the tip it is at each of `DEPTHS`. All
/// in pixels of a `MEASURED_H` pill. The row for no stretch is the resting
/// corner, computed; a stretch past the last row keeps its shape.
const TAPER: [(f32, f32, [f32; 9]); 6] = [
    (10.0, 46.0, [33., 22., 15., 11., 8., 6., 4., 2., 1.]),
    (16.0, 60.0, [44., 28., 18., 12., 8., 6., 4., 2., 1.]),
    (25.0, 68.0, [51., 34., 23., 16., 11., 8., 5., 3., 1.5]),
    (30.0, 76.0, [55., 36., 25., 16., 11., 7.5, 5., 3., 1.5]),
    (37.0, 86.0, [62., 42., 29., 20., 12.5, 8., 5., 3., 1.]),
    (47.0, 98.0, [72., 50., 36., 25., 15., 9., 5., 3., 1.]),
];

/// How far past its edge the trailing tip rounds out once stretched, and
/// the stretch that gets it all the way, in the same pixels. The rows above
/// stop short of the tip, where the recording's glyphs cover it.
const TIP: f32 = 4.5;
const TIP_FULL: f32 = 16.0;

/// The radius the leading end rounds out to, and the stretch that gets it
/// there, as fractions of the height.
const LEAD_RADIUS: f32 = 29.0 / MEASURED_H;
const LEAD_FULL: f32 = 14.0 / MEASURED_H;

/// A quarter circle as one cubic.
const KAPPA: f32 = 0.552_284_8;

/// One end of the pill, its upper half, as cubic segments from the top
/// edge down to the tip: `[inset from the tip, depth below the top]`.
/// The segments start at `[from, 0]` and end at `[tip, to]`, a negative
/// inset reaching past the side's edge.
#[derive(Clone, Copy)]
pub struct End {
    from: f32,
    segments: [[[f32; 2]; 3]; 11],
    len: usize,
    tip: f32,
    to: f32,
}

impl End {
    fn corner(radius: f32) -> End {
        let mut segments = [[[0.0; 2]; 3]; 11];
        segments[0] = [
            [radius * (1.0 - KAPPA), 0.0],
            [0.0, radius * (1.0 - KAPPA)],
            [0.0, radius],
        ];
        End {
            from: radius,
            segments,
            len: 1,
            tip: 0.0,
            to: radius,
        }
    }

    /// The comet tail at `stretch` points, on a pill `h` tall whose resting
    /// radius is `rest`.
    fn taper(h: f32, rest: f32, stretch: f32) -> End {
        let px = MEASURED_H / h;
        let r = rest * px;
        let resting: [f32; 9] = std::array::from_fn(|i| {
            let k = DEPTHS[i].min(r);
            r - (r * r - (r - k) * (r - k)).max(0.0).sqrt()
        });
        let s = (stretch * px).min(TAPER[TAPER.len() - 1].0);
        let mut low = (0.0, r, resting);
        let mut high = TAPER[0];
        for row in TAPER {
            high = row;
            if s <= row.0 {
                break;
            }
            low = row;
        }
        let mix = ((s - low.0) / (high.0 - low.0)).clamp(0.0, 1.0);
        let lerp = |a: f32, b: f32| (a + (b - a) * mix) / px;
        // The points, top edge to tip.
        let tip = TIP * (s / TIP_FULL).min(1.0) / px;
        let mut p = [[0.0f32; 2]; 12];
        p[0] = [lerp(low.1, high.1), 0.0];
        for i in 0..9 {
            p[i + 1] = [lerp(low.2[i], high.2[i]), DEPTHS[i] / px];
        }
        p[10] = [-tip / 2.0, rest.max(p[9][1] + 0.5 / px)];
        p[11] = [-tip, (h / 2.0).max(p[10][1] + 0.5 / px)];
        // Monotone cubic in the depth, so the outline never wiggles.
        let secant = |i: usize| (p[i + 1][0] - p[i][0]) / (p[i + 1][1] - p[i][1]);
        let slope = |i: usize| {
            if i >= 11 {
                return 0.0;
            }
            let (a, b) = (secant(i - 1), secant(i));
            if a * b <= 0.0 {
                0.0
            } else {
                2.0 * a * b / (a + b)
            }
        };
        let mut segments = [[[0.0; 2]; 3]; 11];
        // The first leaves the top edge flat.
        let third = (p[1][1] - p[0][1]) / 3.0;
        segments[0] = [
            [p[0][0] - (p[0][0] - p[1][0]) * KAPPA, 0.0],
            [p[1][0] - slope(1) * third, p[1][1] - third],
            p[1],
        ];
        for i in 1..11 {
            let third = (p[i + 1][1] - p[i][1]) / 3.0;
            segments[i] = [
                [p[i][0] + slope(i) * third, p[i][1] + third],
                [p[i + 1][0] - slope(i + 1) * third, p[i + 1][1] - third],
                p[i + 1],
            ];
        }
        End {
            from: p[0][0],
            segments,
            len: 11,
            tip: -tip,
            to: p[11][1],
        }
    }

    /// The end of a side lagging by `own` while the other lags by `other`:
    /// whichever is behind tapers, the other side's end rounds out.
    fn of(h: f32, rest: f32, own: f32, other: f32) -> End {
        if own > other {
            End::taper(h, rest, own - other)
        } else {
            let full = ((other - own) / (LEAD_FULL * h)).min(1.0);
            End::corner(rest + (LEAD_RADIUS * h - rest).max(0.0) * full)
        }
    }

    /// Squeezed along the pill, for two ends longer than it is.
    fn squeeze(&mut self, by: f32) {
        self.from *= by;
        for seg in &mut self.segments {
            for p in seg {
                p[0] *= by;
            }
        }
    }
}

/// The pill's outline: its box, its resting radius, and how far each side
/// lags.
pub fn outline(rect: [f32; 4], rest: f32, lag_left: f32, lag_right: f32) -> Path {
    let [x, y, w, h] = rect;
    let rest = rest.min(h / 2.0).min(w / 2.0);
    let mut left = End::of(h, rest, lag_left, lag_right);
    let mut right = End::of(h, rest, lag_right, lag_left);
    let long = left.from + right.from;
    if long > w {
        left.squeeze(w / long);
        right.squeeze(w / long);
    }
    let at_left = |p: [f32; 2]| [x + p[0], y + p[1]];
    let at_right = |p: [f32; 2]| [x + w - p[0], y + p[1]];
    let flip = |p: [f32; 2]| [p[0], h - p[1]];
    let mut path = Path::new()
        .move_to(at_left([left.from, 0.0]))
        .line_to(at_right([right.from, 0.0]));
    for [a, b, p] in &right.segments[..right.len] {
        path = path.cubic_to(at_right(*a), at_right(*b), at_right(*p));
    }
    path = path.line_to(at_right(flip([right.tip, right.to])));
    for i in (0..right.len).rev() {
        let [a, b, _] = right.segments[i];
        let back = if i == 0 {
            [right.from, 0.0]
        } else {
            right.segments[i - 1][2]
        };
        path = path.cubic_to(at_right(flip(b)), at_right(flip(a)), at_right(flip(back)));
    }
    path = path.line_to(at_left(flip([left.from, 0.0])));
    for [a, b, p] in &left.segments[..left.len] {
        path = path.cubic_to(at_left(flip(*a)), at_left(flip(*b)), at_left(flip(*p)));
    }
    path = path.line_to(at_left([left.tip, left.to]));
    for i in (0..left.len).rev() {
        let [a, b, _] = left.segments[i];
        let back = if i == 0 {
            [left.from, 0.0]
        } else {
            left.segments[i - 1][2]
        };
        path = path.cubic_to(at_left(b), at_left(a), at_left(back));
    }
    path.close()
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: f32 = 30.0;
    const R: f32 = 10.0;

    /// The inset from the tip at `depth`, walking the end's cubics.
    fn inset(end: &End, depth: f32) -> f32 {
        if depth >= end.to {
            return end.tip;
        }
        let mut from = [end.from, 0.0];
        for [a, b, p] in &end.segments[..end.len] {
            if depth <= p[1] {
                let at = |t: f32, i: usize| {
                    let u = 1.0 - t;
                    u * u * u * from[i]
                        + 3.0 * u * u * t * a[i]
                        + 3.0 * u * t * t * b[i]
                        + t * t * t * p[i]
                };
                let (mut lo, mut hi) = (0.0, 1.0);
                for _ in 0..30 {
                    let mid = (lo + hi) / 2.0;
                    if at(mid, 1) < depth {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                return at(lo, 0);
            }
            from = *p;
        }
        0.0
    }

    fn circle(r: f32, depth: f32) -> f32 {
        r - (r * r - (r - depth.min(r)).powi(2)).sqrt()
    }

    #[test]
    fn at_rest_both_ends_are_the_resting_corner() {
        let end = End::of(H, R, 0.0, 0.0);
        for k in 0..20 {
            let depth = k as f32 * 0.5 + 0.25;
            assert!((inset(&end, depth) - circle(R, depth)).abs() < 0.05);
        }
        let [x, y, w, h] = outline([5.0, 2.0, 80.0, H], R, 0.0, 0.0).bounds().unwrap();
        assert_eq!([x, y, w, h], [5.0, 2.0, 80.0, H]);
    }

    #[test]
    fn a_small_stretch_does_not_jump_from_rest() {
        let (rest, end) = (End::of(H, R, 0.0, 0.0), End::of(H, R, 0.01, 0.0));
        for depth in [1.0, 2.0, 4.0, 7.0] {
            assert!((inset(&rest, depth) - inset(&end, depth)).abs() < 0.5);
        }
    }

    #[test]
    fn the_tail_follows_the_recording() {
        // Extra width to inset at a row 5 px below the top, from the
        // recording (65 px pill), at our height.
        let scale = H / MEASURED_H;
        for (extra, want) in [(10., 15.), (16., 18.), (31., 26.), (47., 36.)] {
            let end = End::of(H, R, extra * scale, 0.0);
            let got = inset(&end, 5.0 * scale);
            assert!(
                (got - want * scale).abs() < 1.5,
                "{extra}: {got} {}",
                want * scale
            );
        }
    }

    #[test]
    fn a_tail_only_grows_with_the_stretch_and_stops() {
        let mut last = End::of(H, R, 0.0, 0.0).from;
        for s in 1..60 {
            let from = End::of(H, R, s as f32, 0.0).from;
            assert!(from >= last - 1e-3);
            last = from;
        }
        assert!((last - 98.0 * H / MEASURED_H).abs() < 1e-3);
    }

    #[test]
    fn the_ends_mirror_each_other() {
        let left = outline([0.0, 0.0, 100.0, H], R, 12.0, 0.0);
        let right = outline([0.0, 0.0, 100.0, H], R, 0.0, 12.0);
        let (a, b) = (left.bounds().unwrap(), right.bounds().unwrap());
        assert!((a[0] - (100.0 - b[0] - b[2])).abs() < 1e-3 && (a[2] - b[2]).abs() < 1e-3);
        for i in 0..=20 {
            let at = left.length() * i as f32 / 20.5;
            let p = left.sample_at(at).unwrap().point;
            let mirrored = [100.0 - p[0], p[1]];
            let near = (0..=2000)
                .map(|j| right.sample_at(right.length() * j as f32 / 2000.5).unwrap())
                .map(|q| (q.point[0] - mirrored[0]).hypot(q.point[1] - mirrored[1]))
                .fold(f32::MAX, f32::min);
            assert!(near < 0.2, "{p:?} {near}");
        }
    }

    #[test]
    fn a_short_pill_never_crosses_itself() {
        for w in [20.0, 40.0, 60.0] {
            for stretch in [0.0, 8.0, 40.0, 400.0] {
                let path = outline([0.0, 0.0, w, H], R, stretch, 0.0);
                let [x, y, bw, bh] = path.bounds().unwrap();
                let tip = TIP * H / MEASURED_H;
                assert!(x >= -tip - 0.01 && y >= -0.01 && bh <= H + 0.01);
                assert!(x + bw <= w + tip + 0.01);
                let (mut l, mut r) = (End::of(H, R, stretch, 0.0), End::of(H, R, 0.0, stretch));
                let long = l.from + r.from;
                if long > w {
                    l.squeeze(w / long);
                    r.squeeze(w / long);
                }
                assert!(l.from + r.from <= w + 0.01);
            }
        }
    }

    #[test]
    fn a_flight_leads_trails_and_lands() {
        let pill = TabPill::default();
        pill.tick(0.0);
        pill.aim("a", Some([0.0, 0.0, 90.0, H]), false);
        pill.aim("b", Some([100.0, 0.0, 90.0, H]), false);
        let mut t = 0.0;
        let mut peak = 0.0f32;
        let mut frames = 0;
        loop {
            t += 1.0 / 60.0;
            let moving = pill.tick(t);
            let d: [f32; 4] = std::array::from_fn(|i| pill.live()[i].get()[0]);
            let (l, r, lag_l, lag_r) = edges(100.0, 190.0, d);
            assert!(
                r - l >= 89.9 && r <= 190.5 && lag_r < 0.5,
                "{l} {r} {lag_r}"
            );
            peak = peak.max(lag_l);
            frames += 1;
            if !moving {
                assert_eq!((l, r), (100.0, 190.0));
                break;
            }
            assert!(frames < 60);
        }
        // The recording stretches 49 px over a 182 px flight.
        assert!((peak / 100.0 - 0.27).abs() < 0.04, "{peak}");
    }

    #[test]
    fn a_turn_back_starts_where_the_pill_is() {
        let pill = TabPill::default();
        let (a, b) = ([0.0, 0.0, 90.0, H], [100.0, 0.0, 70.0, H]);
        let drawn = |pill: &TabPill, tab: [f32; 4]| {
            let d = std::array::from_fn(|i| pill.live()[i].get()[0]);
            let (l, r, ..) = edges(tab[0], tab[0] + tab[2], d);
            (l, r)
        };
        pill.tick(0.0);
        pill.aim("a", Some(a), false);
        pill.aim("b", Some(b), false);
        for f in 1..=6 {
            pill.tick(f as f64 / 60.0);
        }
        let before = drawn(&pill, b);
        let speed = pill.flight.borrow().now().map(|m| m.v);
        pill.aim("a", Some(a), false);
        let after = drawn(&pill, a);
        assert!((before.0 - after.0).abs() < 1e-3 && (before.1 - after.1).abs() < 1e-3);
        assert_eq!(pill.flight.borrow().now().map(|m| m.v), speed);
        assert!(speed.iter().all(|&v| v > 0.0));
        // Still carried the old way for a moment before it turns.
        pill.tick(7.0 / 60.0);
        assert!(drawn(&pill, a).1 > after.1);
    }

    #[test]
    fn views_rebuilt_mid_flight_change_nothing() {
        let (quiet, busy) = (TabPill::default(), TabPill::default());
        let (a, b) = ([0.0, 0.0, 90.0, H], [100.0, 0.0, 90.0, H]);
        for pill in [&quiet, &busy] {
            pill.tick(0.0);
            pill.aim("a", Some(a), false);
            pill.aim("b", Some(b), false);
        }
        for f in 1..40 {
            quiet.tick(f as f64 / 60.0);
            busy.tick(f as f64 / 60.0);
            busy.aim("b", Some(b), false);
            busy.aim("b", None, false);
            for i in 0..4 {
                assert_eq!(quiet.live()[i].get(), busy.live()[i].get());
            }
        }
    }

    #[test]
    fn a_tab_not_laid_out_yet_keeps_the_pill_waiting() {
        let pill = TabPill::default();
        pill.tick(0.0);
        pill.aim("a", Some([0.0, 0.0, 90.0, H]), false);
        assert_eq!(pill.aim("new", None, false), "a");
        assert_eq!(pill.aim("new", Some([92.0, 0.0, 90.0, H]), false), "new");
        assert!(pill.tick(0.016));
    }

    #[test]
    fn a_tab_that_moves_carries_the_pill_and_landing_skips_the_flight() {
        let pill = TabPill::default();
        pill.tick(0.0);
        pill.aim("a", Some([0.0, 0.0, 90.0, H]), false);
        pill.aim("a", Some([40.0, 0.0, 90.0, H]), false);
        assert!(!pill.tick(0.016));
        pill.aim("b", Some([140.0, 0.0, 90.0, H]), true);
        assert!(!pill.tick(0.032));
        assert_eq!(pill.live()[1].get(), [0.0, 0.0]);
    }

    #[test]
    fn a_late_frame_slows_the_flight() {
        let pill = TabPill::default();
        pill.tick(0.0);
        pill.aim("a", Some([0.0, 0.0, 90.0, H]), false);
        pill.aim("b", Some([100.0, 0.0, 90.0, H]), false);
        pill.tick(2.0);
        assert!(pill.live()[0].get()[0] < -40.0);
    }

    /// Two segments, 60 and 80 wide, at `x`.
    fn two(x: f32) -> impl Fn(&str, &str) -> Option<[f32; 4]> {
        move |_, slot| {
            Some(match slot {
                "c-0" => [x, 0.0, 60.0, 26.0],
                _ => [x + 62.0, 0.0, 80.0, 26.0],
            })
        }
    }

    #[test]
    fn the_first_pick_flies_though_nothing_was_drawn_in_between() {
        let pills = Pills::default();
        pills.tick(0.0);
        pills.aim("c", 2, Some(0));
        pills.measure(false, two(0.0));
        let (pill, slot) = pills.aim("c", 2, Some(1));
        assert_eq!(slot.as_deref(), Some("c-1"));
        assert_eq!(pill.live()[1].get()[0], -62.0);
        assert!(pill.tick(0.016));
    }

    #[test]
    fn a_control_that_moves_or_comes_back_has_its_pill_in_place() {
        let pills = Pills::default();
        pills.aim("c", 2, Some(0));
        pills.measure(false, two(0.0));
        pills.aim("c", 2, Some(0));
        pills.measure(false, two(40.0));
        let (pill, _) = pills.aim("c", 2, Some(0));
        assert_eq!(pill.live()[1].get()[0], 0.0);

        pills.measure(false, |_, _| None);
        assert!(pills.controls.borrow().is_empty());
        pills.aim("c", 2, Some(1));
        pills.measure(false, two(0.0));
        let (pill, slot) = pills.aim("c", 2, Some(1));
        assert_eq!(slot.as_deref(), Some("c-1"));
        assert!(!pill.tick(0.016));
    }

    #[test]
    fn reduced_motion_lands_the_pill() {
        let pills = Pills::default();
        pills.aim("c", 2, Some(0));
        pills.measure(true, two(0.0));
        let (pill, _) = pills.aim("c", 2, Some(1));
        assert_eq!(pill.live()[1].get()[0], 0.0);
        assert!(!pill.tick(0.016));
    }
}
