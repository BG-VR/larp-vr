//! VR hands in first person (with `LARP_VR_HANDS`, experimental): the
//! player's arms posed onto the controllers where the title draws them.
//!
//! Every skinned thing's bone palette is built each frame from its
//! skeleton's pose (`palette_build`, title+0x4E332B0, and
//! `palette_build_too`, title+0x534D620). The skeleton `S` keeps its pose
//! in a buffer `[S]`: past 0x30 bytes, one 48-byte transform (rotation
//! `x y z w`, place, scale) per bone, each bone's parent-relative first,
//! then from entry `[S+0x1D8]` on its transform in the model's space (x
//! right, y ahead, z up; the origin at the hips), the bone's entry in that
//! second run given by the `i16` table after both (at `[S+0x1D8] * 96`).
//! The skeleton's data `[S+0x18]` has each bone's parent (`i16`, at
//! `[data+0x40]`). The player's ped's matrix (`+0x40`) takes the model's
//! space to the world.
//!
//! Before a palette is built for the player's skeleton (the one whose
//! palette goes to the player's ped's first slot's instance), with first
//! person on and the controllers' aim lately given: each hand (a bone with
//! four or more fingers; the right one's shoulder on the model's +x), with
//! all under it, turned and put at its controller; the forearm and upper
//! arm turned to reach it (two bones, the elbow bent as it was; past the
//! arm's reach, the shoulder carried along). The right hand holding a gun
//! is turned so the gun's barrel goes along the controller; otherwise each
//! hand grips its controller (fingers ahead, thumb up). Afterwards the pose
//! is put back, so nothing else of the title sees it. The gun goes with the
//! hand (`aimtarget::gun_placed`, from [`hand_moved`]).
//!
//! Any other skeleton of the player's (built from the same data, and kept by
//! the player's ped: its matrix `[S+8]` is the ped's, or one at the ped's
//! place; in first person the title draws the player from more than one) is
//! posed the same way. Other peds share the data, so the data alone is not
//! enough.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// How far behind the controller's aim the wrist is (m).
const GRIP: f32 = 0.07;
/// Fewest bones a skeleton is taken for a ped's with.
const FEWEST: i32 = 200;
const MOST: i32 = 4096;

/// An arm's bones, found from a skeleton's parents.
#[derive(Clone)]
struct Arm {
    upper: usize,
    fore: usize,
    hand: usize,
    /// Under the upper arm, not under the forearm (the upper arm with them).
    upper_only: Vec<usize>,
    /// Under the forearm, not under the hand (the forearm with them).
    fore_only: Vec<usize>,
    /// The hand and all under it.
    hand_all: Vec<usize>,
}

/// Both arms, found from a skeleton's parents.
type Rig = [Arm; 2];

/// The rig found for a skeleton's data (or none there).
static RIG: Mutex<Option<(usize, Option<Rig>)>> = Mutex::new(None);

/// The player's ped's first slot's instance, and when looked up (ms).
static INSTANCE: AtomicUsize = AtomicUsize::new(0);
/// The skeleton whose palette last went to that instance: the player's,
/// every part of whose drawing (the first-person arms among them) is posed.
static SKELETON: AtomicUsize = AtomicUsize::new(0);
static LOOKED: AtomicU64 = AtomicU64::new(0);
static EPOCH: OnceLock<Instant> = OnceLock::new();

fn now_ms() -> u64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// For the gun: the hand's place as the title had it and as posed (world),
/// the turn (the world's axes turned: a vector's turn is the sum of these
/// times its coordinates), and when (ms).
#[derive(Clone, Copy)]
pub(crate) struct Moved {
    pub was: [f32; 3],
    pub now: [f32; 3],
    pub turn: [[f32; 3]; 3],
    pub at: u64,
}
static MOVED: Mutex<Option<Moved>> = Mutex::new(None);
/// For the log: poses.
static POSED: AtomicU64 = AtomicU64::new(0);
static TOLD: Mutex<Option<Instant>> = Mutex::new(None);

/// The right hand's bones (the hand and all under it) last posed.
static HAND_BONES: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// Whether `bone` of the player's skeleton is the right hand's or under it
/// (what hangs from it goes with it).
pub(crate) fn in_hand(bone: i16) -> bool {
    usize::try_from(bone).is_ok_and(|b| HAND_BONES.lock().unwrap_or_else(|e| e.into_inner()).contains(&b))
}

/// The hand's last move, if lately (100 ms).
pub(crate) fn hand_moved() -> Option<Moved> {
    let m = (*MOVED.lock().unwrap_or_else(|e| e.into_inner()))?;
    (now_ms().saturating_sub(m.at) < 100).then_some(m)
}

fn read<T: Copy>(at: usize) -> Option<T> {
    let mut b = Vec::with_capacity(size_of::<T>());
    if crate::vehicle::copy_out(at as u64, size_of::<T>(), &mut b) != size_of::<T>() {
        return None;
    }
    // SAFETY: `b` holds `size_of::<T>()` bytes; `T` is plain data.
    Some(unsafe { (b.as_ptr() as *const T).read_unaligned() })
}

fn pointer_like(q: usize) -> bool {
    (0x1_0000..0x7fff_ffff_0000).contains(&q)
}

/// The pose put back after the palette is built.
pub struct Saved(Vec<(usize, [u8; 48])>);

/// Before a palette is built for `skeleton` into `out`: the player's arms
/// posed, if they are to be; what to put back.
pub fn before(skeleton: usize, out: usize) -> Option<Saved> {
    if !crate::firstperson::on_player() {
        return None;
    }
    let now = now_ms();
    if now.saturating_sub(LOOKED.load(Ordering::Relaxed)) > 250 {
        LOOKED.store(now, Ordering::Relaxed);
        let instance = crate::vehicle::local_player()
            .and_then(|p| read::<u64>(p + 0x28))
            .unwrap_or(0) as usize;
        INSTANCE.store(instance, Ordering::Relaxed);
    }
    let instance = INSTANCE.load(Ordering::Relaxed);
    if instance != 0 && (out == instance + 0x268 || out == instance + 0x2a8) {
        SKELETON.store(skeleton, Ordering::Relaxed);
    }
    if skeleton == 0 {
        return None;
    }
    if skeleton != SKELETON.load(Ordering::Relaxed) {
        return other(skeleton);
    }
    pose(skeleton, true)
}

/// A skeleton not the player's: posed as the player's if built from the same
/// data and kept by the player's ped.
fn other(skeleton: usize) -> Option<Saved> {
    // SAFETY: the title's skeleton, passed to the function about to build
    // from it, on this thread.
    let (data, bones) = unsafe {
        let s = skeleton as *const u8;
        ((s.add(0x18) as *const usize).read_unaligned(), (s.add(0x1d0) as *const i32).read_unaligned())
    };
    if !(FEWEST..MOST).contains(&bones) || !pointer_like(data) {
        return None;
    }
    let player_data = RIG.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(d, _)| *d);
    (player_data == Some(data) && owned(skeleton)).then(|| pose(skeleton, false)).flatten()
}

/// Whether `skeleton`'s matrix (`[S+8]`) is the player's ped's, or one
/// within half a metre of the ped's place.
fn owned(skeleton: usize) -> bool {
    let Some(player) = crate::vehicle::local_player() else {
        return false;
    };
    let Some(matrix) = read::<u64>(skeleton + 8).map(|m| m as usize) else {
        return false;
    };
    if matrix == player + 0x40 {
        return true;
    }
    if !pointer_like(matrix) {
        return false;
    }
    let (Some(theirs), Some(ours)) = (read::<[f32; 4]>(matrix + 0x30), read::<[f32; 4]>(player + 0x70)) else {
        return false;
    };
    let d = sub(crate::aimtarget::unpack(theirs), crate::aimtarget::unpack(ours));
    d.iter().all(|c| c.is_finite()) && dot(d, d) < 0.25
}

/// After it: the pose put back.
pub fn after(saved: Option<Saved>) {
    for (at, bytes) in saved.into_iter().flat_map(|s| s.0) {
        // SAFETY: entries of the pose buffer changed in `pose`, on this
        // thread, during the title's call.
        unsafe { (at as *mut [u8; 48]).write_unaligned(bytes) };
    }
}

fn rig(data: usize, bones: usize) -> Option<Rig> {
    let mut held = RIG.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((d, rig)) = held.as_ref()
        && *d == data
    {
        return rig.clone();
    }
    let rig = find_rig(data, bones);
    tracing::info!(
        data = format_args!("{data:#x}"),
        bones,
        arms = ?rig.as_ref().map(|r| r.clone().map(|a| (a.upper, a.fore, a.hand, a.upper_only.len(), a.fore_only.len(), a.hand_all.len()))),
        "VR arms: the player's skeleton's right arm"
    );
    *held = Some((data, rig.clone()));
    rig
}

fn find_rig(data: usize, bones: usize) -> Option<Rig> {
    let parents_at = read::<u64>(data + 0x40)? as usize;
    let mut b = Vec::with_capacity(bones * 2);
    if crate::vehicle::copy_out(parents_at as u64, bones * 2, &mut b) != bones * 2 {
        return None;
    }
    let parents: Vec<i16> = b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
    let mut kids = vec![Vec::new(); bones];
    for (i, &p) in parents.iter().enumerate() {
        if p >= 0 && (p as usize) < bones && p as usize != i {
            kids[p as usize].push(i);
        }
    }
    fn depth(kids: &[Vec<usize>], i: usize, left: u32) -> u32 {
        if left == 0 {
            return 0;
        }
        1 + kids[i].iter().map(|&k| depth(kids, k, left - 1)).max().unwrap_or(0)
    }
    fn under(kids: &[Vec<usize>], i: usize, out: &mut Vec<usize>) {
        out.push(i);
        for &k in &kids[i] {
            if out.len() < 4096 {
                under(kids, k, out);
            }
        }
    }
    // Hands: four or more fingers (chains of three or more).
    let hands: Vec<usize> = (0..bones)
        .filter(|&i| kids[i].iter().filter(|&&k| depth(&kids, k, 8) >= 3).count() >= 4)
        .collect();
    if hands.len() != 2 {
        tracing::info!(?hands, "VR arms: not two hands in the player's skeleton");
        return None;
    }
    let arm = |hand: usize| -> Option<Arm> {
        let fore = usize::try_from(parents[hand]).ok()?;
        let upper = usize::try_from(parents[fore]).ok()?;
        let mut hand_all = Vec::new();
        under(&kids, hand, &mut hand_all);
        let mut fore_all = Vec::new();
        under(&kids, fore, &mut fore_all);
        let mut upper_all = Vec::new();
        under(&kids, upper, &mut upper_all);
        let fore_only = fore_all.iter().copied().filter(|i| !hand_all.contains(i)).collect();
        let upper_only = upper_all.iter().copied().filter(|i| !fore_all.contains(i)).collect();
        Some(Arm { upper, fore, hand, upper_only, fore_only, hand_all })
    };
    Some([arm(hands[0])?, arm(hands[1])?])
}

type V = [f32; 3];
type Q = [f32; 4];

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V, s: f32) -> V {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V, b: V) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn length(a: V) -> f32 {
    dot(a, a).sqrt()
}
fn unit(a: V) -> Option<V> {
    let n = length(a);
    (n > 1e-6 && n.is_finite()).then(|| scale(a, 1.0 / n))
}

/// Hamilton product `a b` (`b` first, then `a`).
fn qmul(a: Q, b: Q) -> Q {
    let [ax, ay, az, aw] = a;
    let [bx, by, bz, bw] = b;
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}
fn qrot(q: Q, v: V) -> V {
    let u = [q[0], q[1], q[2]];
    let t = scale(cross(u, v), 2.0);
    add(add(v, scale(t, q[3])), cross(u, t))
}
fn qnorm(q: Q) -> Q {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt().max(1e-9);
    q.map(|c| c / n)
}
/// The least turn taking direction `a` to `b`.
fn qbetween(a: V, b: V) -> Option<Q> {
    let (a, b) = (unit(a)?, unit(b)?);
    let c = cross(a, b);
    let w = 1.0 + dot(a, b);
    if w < 1e-5 {
        // Opposite: half a turn about any axis across.
        let axis = unit(cross(a, [1.0, 0.0, 0.0])).or_else(|| unit(cross(a, [0.0, 1.0, 0.0])))?;
        return Some([axis[0], axis[1], axis[2], 0.0]);
    }
    Some(qnorm([c[0], c[1], c[2], w]))
}
/// The turn whose matrix has columns `x y z` (orthonormal).
fn qfrom_columns(x: V, y: V, z: V) -> Q {
    let (m00, m11, m22) = (x[0], y[1], z[2]);
    let trace = m00 + m11 + m22;
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [(y[2] - z[1]) / s, (z[0] - x[2]) / s, (x[1] - y[0]) / s, 0.25 * s]
    } else if m00 > m11 && m00 > m22 {
        let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        [0.25 * s, (y[0] + x[1]) / s, (z[0] + x[2]) / s, (y[2] - z[1]) / s]
    } else if m11 > m22 {
        let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        [(y[0] + x[1]) / s, 0.25 * s, (z[1] + y[2]) / s, (z[0] - x[2]) / s]
    } else {
        let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        [(z[0] + x[2]) / s, (z[1] + y[2]) / s, 0.25 * s, (x[1] - y[0]) / s]
    };
    qnorm(q)
}

/// A bone's transform in the model's space, in the pose buffer.
#[derive(Clone, Copy)]
struct Bone {
    at: usize,
    rot: Q,
    place: V,
}

/// The arms of `skeleton` (the player's, `main`, or another of its data)
/// posed onto the controllers.
fn pose(skeleton: usize, main: bool) -> Option<Saved> {
    // SAFETY (all the reads below of the skeleton and its buffer): the
    // title's skeleton, passed to the function about to build from it, on
    // this thread; checked as pointers and counts first.
    let (buffer, bones, model, data) = unsafe {
        let s = skeleton as *const u8;
        (
            (s as *const usize).read_unaligned(),
            (s.add(0x1d0) as *const i32).read_unaligned(),
            (s.add(0x1d8) as *const i32).read_unaligned(),
            (s.add(0x18) as *const usize).read_unaligned(),
        )
    };
    if !pointer_like(buffer) || !pointer_like(data) || !(FEWEST..MOST).contains(&bones) || !(bones..MOST).contains(&model) {
        return None;
    }
    let rig = rig(data, bones as usize)?;
    let model = model as usize;
    let table = buffer + 0x30 + model * 96;
    let entry = |bone: usize| -> Option<usize> {
        // SAFETY: as above: the table has an entry for every bone.
        let i = unsafe { ((table + bone * 2) as *const i16).read_unaligned() };
        (0..model as i16).contains(&i).then(|| buffer + 0x30 + (model + i as usize) * 48)
    };
    let bone = |b: usize| -> Option<Bone> {
        let at = entry(b)?;
        // SAFETY: an entry of the buffer's model-space run.
        let raw = unsafe { (at as *const [f32; 12]).read_unaligned() };
        Some(Bone { at, rot: [raw[0], raw[1], raw[2], raw[3]], place: [raw[4], raw[5], raw[6]] })
    };
    // The arms by their shoulders' side (+x the right; the gun hangs from a
    // bone under its hand), not by the hands, which cross over to aim.
    let side = |a: &Arm| bone(a.upper).map(|u| u.place[0] > 0.0);
    let right = rig.iter().find(|a| side(a) == Some(true))?.clone();
    let left = rig.iter().find(|a| side(a) == Some(false)).cloned();
    if main && *HAND_BONES.lock().unwrap_or_else(|e| e.into_inner()) != right.hand_all {
        *HAND_BONES.lock().unwrap_or_else(|e| e.into_inner()) = right.hand_all.clone();
    }

    let hold = crate::aimtarget::hold()?;
    let player = crate::vehicle::local_player()?;
    let m = read::<[[f32; 4]; 4]>(player + 0x40)?;
    let (rx, ry, rz) = ([m[0][0], m[0][1], m[0][2]], [m[1][0], m[1][1], m[1][2]], [m[2][0], m[2][1], m[2][2]]);
    let origin = crate::aimtarget::unpack(m[3]);
    let to_model_dir = |v: V| [dot(v, rx), dot(v, ry), dot(v, rz)];
    let to_model = |p: V| to_model_dir(sub(p, origin));
    let to_world = |p: V| add(add(add(scale(rx, p[0]), scale(ry, p[1])), scale(rz, p[2])), origin);

    let mut saved = Vec::new();
    // The right hand: turned so the gun's barrel and up (as the title holds
    // it) go along the controller's ahead and up; before the gun is known,
    // as it was to the camera.
    let [cf, cl, cu] = hold.controller.map(to_model_dir);
    let gun = crate::aimtarget::gun_basis().and_then(|(barrel, up)| {
        let b = unit(to_model_dir(barrel))?;
        let l = unit(cross(to_model_dir(up), b))?;
        Some([b, l, cross(b, l)])
    });
    let turn = match gun {
        Some([f, l, u]) => qmul(qfrom_columns(cf, cl, cu), conj(qfrom_columns(f, l, u))),
        None => {
            let hand = bone(right.hand)?;
            qmul(gripping([cf, cl, cu]), conj(hand.rot))
        }
    };
    let wrist = sub(to_model(hold.hand), scale(cf, GRIP));
    let (hand_was, wrist, beyond, reached) = reach(&right, wrist, turn, &bone, &mut saved)?;

    let world_turn = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|axis| {
        // The world's axis, in the model's space, turned, back in the world.
        let t = qrot(turn, to_model_dir(axis));
        add(add(scale(rx, t[0]), scale(ry, t[1])), scale(rz, t[2]))
    });
    if main {
        *MOVED.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(Moved { was: to_world(hand_was), now: to_world(wrist), turn: world_turn, at: now_ms() });
    }

    // The left hand: gripping the left controller.
    let left_beyond = left.zip(hold.left).and_then(|(arm, (place, axes))| {
        let [cf, cl, cu] = axes.map(to_model_dir);
        let turn = qmul(gripping([cf, cl, cu]), conj(bone(arm.hand)?.rot));
        let wrist = sub(to_model(place), scale(cf, GRIP));
        reach(&arm, wrist, turn, &bone, &mut saved).map(|r| r.2)
    });

    if !main {
        return Some(Saved(saved));
    }
    let n = POSED.fetch_add(1, Ordering::Relaxed) + 1;
    let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
    if told.is_none_or(|t| t.elapsed().as_secs() >= 10) {
        *told = Some(Instant::now());
        tracing::info!(
            posed = n,
            beyond,
            reach = reached,
            left_tracked = hold.left.is_some(),
            left_beyond = ?left_beyond,
            "VR arms: the arms on the controllers"
        );
    }
    Some(Saved(saved))
}

/// A hand's turn gripping a controller whose axes are `ahead, left, up`
/// (model space): the hand's own axes (either hand's: x from the wrist to
/// the fingers, y to the thumb, the fingers curling to -z on the right and
/// +z on the left) with the fingers ahead, the thumb up and the palm facing
/// in (x ahead, y up, z right).
fn gripping([ahead, left, up]: [V; 3]) -> Q {
    qfrom_columns(ahead, up, scale(left, -1.0))
}

/// `arm` posed so its wrist is at `wrist` and its hand turned by `turn`
/// (model space): the hand and all under it turned and moved there, the
/// forearm and upper arm turned to reach it (two bones, the elbow bent as
/// it was; past the arm's reach, the shoulder carried toward the wrist, the
/// title's shoulder not being the player's). What it changes is kept in
/// `saved`. The hand's place as it was, the wrist's now, how far the
/// shoulder was carried, and the reach.
fn reach(
    arm: &Arm,
    wrist: V,
    turn: Q,
    bone: &dyn Fn(usize) -> Option<Bone>,
    saved: &mut Vec<(usize, [u8; 48])>,
) -> Option<(V, V, f32, f32)> {
    let (upper, fore, hand) = (bone(arm.upper)?, bone(arm.fore)?, bone(arm.hand)?);
    let s = upper.place;
    let (a, b) = (length(sub(fore.place, s)), length(sub(hand.place, fore.place)));
    if a < 0.05 || b < 0.05 {
        return None;
    }
    let to = sub(wrist, s);
    let dir = unit(to)?;
    let beyond = (length(to) - (a + b - 1e-3)).max(0.0);
    let s_was = s;
    let s = add(s, scale(dir, beyond));
    let d = length(sub(wrist, s)).clamp((a - b).abs() + 1e-3, a + b - 1e-3);
    let bent = sub(fore.place, s_was);
    let side = unit(sub(bent, scale(dir, dot(bent, dir)))).or_else(|| unit(sub([0.0, 0.0, -1.0], scale(dir, -dir[2]))))?;
    let cos = ((a * a + d * d - b * b) / (2.0 * a * d)).clamp(-1.0, 1.0);
    let sin = (1.0 - cos * cos).sqrt();
    let elbow = add(s, add(scale(dir, a * cos), scale(side, a * sin)));
    let wrist = add(s, scale(dir, d));
    let upper_turn = qbetween(sub(fore.place, s_was), sub(elbow, s))?;
    let fore_turn = qbetween(sub(hand.place, fore.place), sub(wrist, elbow))?;

    let mut moved = |bones: &[usize], pivot_was: V, pivot_now: V, by: Q| {
        for &i in bones {
            let Some(b) = bone(i) else { continue };
            // SAFETY: an entry of the pose buffer's model-space run, on the
            // title's thread during its call (as in `pose`).
            let raw = unsafe { (b.at as *const [u8; 48]).read_unaligned() };
            saved.push((b.at, raw));
            let rot = qnorm(qmul(by, b.rot));
            let place = add(pivot_now, qrot(by, sub(b.place, pivot_was)));
            if rot.iter().chain(&place).all(|c| c.is_finite()) {
                // SAFETY: as above.
                unsafe {
                    (b.at as *mut [f32; 4]).write_unaligned(rot);
                    ((b.at + 16) as *mut [f32; 3]).write_unaligned(place);
                }
            }
        }
    };
    moved(&arm.upper_only, s_was, s, upper_turn);
    moved(&arm.fore_only, fore.place, elbow, fore_turn);
    moved(&arm.hand_all, hand.place, wrist, turn);
    Some((hand.place, wrist, beyond, d))
}

fn conj(q: Q) -> Q {
    [-q[0], -q[1], -q[2], q[3]]
}
