//! The `immersive` mode's drawing: each eye of the headset, at its own
//! pose and field of view, made from the title's latest picture and its
//! depth, at every headset frame.
//!
//! - **Prep** (once a picture): the picture's distances, one float a
//!   pixel at the picture's size: the title's depth made linear, and where
//!   the interface covers the picture (it differs from the colour without
//!   the interface) the interface's own distance, so that it stays flat.
//! - **Panorama** (once a picture, `LARP_VR_FILL`): the colour without the
//!   interface written into an equirectangular map of directions in the
//!   title's world (by the camera's axes), where the picture sees: what the
//!   eyes look at outside the title's picture is shown from it, dimmed, so
//!   the headset's whole field of view is filled with what was seen there
//!   last.
//! - **View** (each eye, each headset frame): a ray from the eye, in the
//!   frame's camera's space (the eye's place relative to where the camera
//!   stands, and its turn relative to the camera's), marched in steps of
//!   inverse distance against the picture's distances: the first step that
//!   lands behind the surface the picture has there is the point seen,
//!   refined between that step and the last. Leaning and turning the head
//!   thus see the picture's points from where the eye is (`LARP_VR_6DOF`);
//!   what the title's one view hides behind a near object is not there, and
//!   is filled by the near object stretched over it.

use windows::Win32::Foundation::{CloseHandle, HANDLE, RECT};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;

use super::{Picture, transition};

const SOURCE: &str = r#"
Texture2D<float4> full : register(t0);
Texture2D<float4> bare : register(t1);
Texture2D<float> depth : register(t2);
Texture2D<float> zmap : register(t3);
Texture2D<float4> pano : register(t4);
// The picture as shown, interface and all, for the panel.
Texture2D<float4> shown : register(t5);
// The interface alone, as the title blends it (premultiplied; `HAS_UI`).
Texture2D<float4> ui : register(t6);
// How much of the picture's middle the interface covers (x), and where the
// right controller's ray meets the picture (yz; w: 1 if it does).
Texture2D<float4> cover : register(t7);
SamplerState smooth : register(s0);
SamplerState around : register(s1);
cbuffer Params : register(b0) {
    float4 g[15];
};
#define MODE asuint(g[0].x)
#define PAPER_WHITE g[0].y
#define USE_BARE asuint(g[0].z)
#define HUD_THRESHOLD g[0].w
#define RENDER g[1].xy
#define NEAR_Z g[1].z
#define FAR_Z g[1].w
#define INVERTED asuint(g[2].x)
#define HUD_Z g[2].y
#define SRC_TAN g[2].zw
#define EYE_TAN g[3]
#define ROT0 g[4].xyz
#define ROT1 g[5].xyz
#define ROT2 g[6].xyz
#define ORIGIN g[7].xyz
#define W_MAX g[7].w
#define AXIS_RIGHT g[8].xyz
#define AXIS_UP g[9].xyz
#define AXIS_BACK g[10].xyz
#define FILL g[11].x
// Negative: an overlay over what the eye already shows from another
// picture (`Eye::overlay`): what this picture does not truly show is left.
#define OVERLAY (FILL < 0.0)
#define MARCH_STEPS asuint(g[11].y)
#define PIC g[11].zw
#define FLAGS asuint(g[12].x)
// The interface is drawn apart, on its panel: where the panel shows it
// (`on_panel`) the scene is the colour without it, and elsewhere (marks
// on the world, in the picture's middle) it stays on the scene, on the
// surface it marks.
#define HUD_APART ((FLAGS & 1u) != 0u)
#define HAS_UI ((FLAGS & 2u) != 0u)
// The title shows an interface over the whole picture that the coverage
// may not tell: all of it on the panel, as for a menu.
#define WHOLE_HUD ((FLAGS & 4u) != 0u)
// The right controller's ray in the camera's space (its place, scaled
// metres; its direction), while it steers the title's aim: the crosshair
// (the interface in a small square at the picture's middle) is moved to
// where it meets the picture.
#define AIM_ON (g[13].w > 0.5)
#define AIM_O g[13].xyz
#define AIM_D g[14].xyz
static const float PI = 3.14159265;

struct Corner {
    float4 at : SV_Position;
    float2 uv : TEXCOORD0;
};
Corner corner(uint i : SV_VertexID) {
    Corner c;
    c.uv = float2(float(i & 1), float(i >> 1)) * 2.0;
    c.at = float4(c.uv.x * 2.0 - 1.0, 1.0 - c.uv.y * 2.0, 0.0, 1.0);
    return c;
}
float3 srgb_to_linear(float3 c) {
    c = saturate(c);
    return lerp(c / 12.92, pow((c + 0.055) / 1.055, 2.4), step(0.04045, c));
}
float3 pq_to_linear(float3 pq) {
    float3 p = pow(max(pq, 0.0), 1.0 / 78.84375);
    float3 num = max(p - 0.8359375, 0.0);
    float3 den = max(18.8515625 - 18.6875 * p, 1e-6);
    return pow(num / den, 1.0 / 0.1593017578125) * 10000.0;
}
float3 decode(float3 rgb) {
    if (MODE == 1u) {
        return max(rgb, 0.0);
    }
    if (MODE == 2u) {
        float3 n = pq_to_linear(rgb) / PAPER_WHITE;
        return max(float3(
            1.6604910 * n.r - 0.5876411 * n.g - 0.0728499 * n.b,
           -0.1245505 * n.r + 1.1328999 * n.g - 0.0083494 * n.b,
           -0.0181508 * n.r - 0.1005789 * n.g + 1.1187297 * n.b), 0.0);
    }
    return srgb_to_linear(rgb);
}
float distance_at(float d) {
    if (INVERTED != 0u) {
        return FAR_Z > 1e6 ? NEAR_Z / max(d, 1e-7)
                           : NEAR_Z * FAR_Z / max(NEAR_Z + d * (FAR_Z - NEAR_Z), 1e-7);
    }
    return FAR_Z > 1e6 ? NEAR_Z / max(1.0 - d, 1e-7)
                       : NEAR_Z * FAR_Z / max(FAR_Z - d * (FAR_Z - NEAR_Z), 1e-7);
}

// The interface at `uv`, linear and premultiplied: the title's own
// interface texture where blending it over the colour without the
// interface makes the picture (so it is the interface there); else what
// the picture has over that colour, as the least cover that explains the
// difference (the interface taken as white where it brightens the scene,
// black where it darkens it), in the picture's own values (where the
// title blended it). Differences too small to be an interface are none.
float4 hud_at(float2 uv) {
    float3 f = shown.SampleLevel(smooth, uv, 0).rgb;
    float3 b = bare.SampleLevel(smooth, uv, 0).rgb;
    if (HAS_UI) {
        float4 u = ui.SampleLevel(smooth, uv, 0);
        float3 off = abs(u.rgb + b * (1.0 - u.a) - f);
        if (max(off.r, max(off.g, off.b)) < 4.0 / 255.0) {
            if (u.a < 1.0 / 255.0) {
                return float4(0.0, 0.0, 0.0, 0.0);
            }
            return float4(decode(u.rgb / u.a) * u.a, u.a);
        }
    }
    float3 apart = abs(f - b);
    if (max(apart.r, max(apart.g, apart.b)) < 4.0 / 255.0) {
        return float4(0.0, 0.0, 0.0, 0.0);
    }
    float3 top = max(1.0, max(f, b));
    float3 up = (f - b) / max(top - b, 0.1);
    float3 down = (b - f) / max(b, 0.1);
    float3 each = max(up, down);
    float a = saturate(max(each.r, max(each.g, each.b)));
    float3 h = b + (f - b) / max(a, 1e-3);
    return float4(decode(h) * a, a);
}

// The picture's edges and corners, where the title keeps its interface
// proper (map, health, money, weapon, messages, subtitles).
bool panel_region(float2 uv) {
    return uv.x < 0.2 || uv.x > 0.8 || uv.y < 0.15 || uv.y > 0.85;
}
// A menu (pause menu, map): the interface covers much of the
// picture's middle; all of it goes to the panel then.
bool menu() {
    return WHOLE_HUD || cover.Load(int3(0, 0, 0)).x > 0.3;
}
bool on_panel(float2 uv) {
    return HUD_APART && (panel_region(uv) || menu());
}
// Half the crosshair's square, in the picture's pixels: room for it as it
// spreads while shooting.
float crosshair_half() {
    return 0.08 * PIC.y;
}
// How big the crosshair is drawn where the controller points, of its size
// in the picture.
static const float CROSSHAIR_SCALE = 0.25;
// The scene's colour at `uv`.
float3 scene_at(float2 uv) {
    float3 f = full.SampleLevel(smooth, uv, 0).rgb;
    float3 b = bare.SampleLevel(smooth, uv, 0).rgb;
    if (on_panel(uv)) {
        return b;
    }
    if (AIM_ON && HUD_APART) {
        float4 aim = cover.Load(int3(0, 0, 0));
        if (aim.w > 0.5) {
            float half_ = crosshair_half();
            // The middle's square: the scene without it.
            float3 here = all(abs((uv - 0.5) * PIC) < half_) ? b : f;
            // Where the controller points: the crosshair (what the
            // interface has in the middle's square), smaller, over the
            // scene: of 4x4 points of the picture's square under this
            // pixel, those the interface covers, blended by how many.
            float2 from_aim = (uv - aim.yz) * PIC;
            if (all(abs(from_aim) < half_ * CROSSHAIR_SCALE)) {
                float2 src = 0.5 + from_aim / CROSSHAIR_SCALE / PIC;
                float step_ = 0.25 / CROSSHAIR_SCALE;
                float3 sum = float3(0.0, 0.0, 0.0);
                float n = 0.0;
                [unroll] for (uint j = 0u; j < 4u; j++) {
                    [unroll] for (uint i = 0u; i < 4u; i++) {
                        float2 at = src + (float2(i, j) - 1.5) * step_ / PIC;
                        float3 sf = full.SampleLevel(smooth, at, 0).rgb;
                        float3 apart = abs(sf - bare.SampleLevel(smooth, at, 0).rgb);
                        if (max(apart.r, max(apart.g, apart.b)) > 4.0 / 255.0) {
                            sum += sf;
                            n += 1.0;
                        }
                    }
                }
                if (n > 0.0) {
                    return lerp(here, sum / n, n / 16.0);
                }
            }
            return here;
        }
    }
    return f;
}

bool projected(float3 v, out float2 uv);

// Whether the controller's ray's point at distance `t` is at or behind the
// picture's surface there (from the title's depth).
bool aim_behind(float t, out float2 uv, out bool inside) {
    float3 p = AIM_O + normalize(AIM_D) * t;
    inside = projected(p, uv);
    if (!inside) {
        return false;
    }
    int2 at = int2(min(uv * RENDER, RENDER - 1.0));
    return -p.z >= distance_at(depth.Load(int3(at, 0)));
}

// Where the controller's ray meets the picture: its first point behind the
// surface, coming from in front of it (not behind a near thing, as the gun
// and hands are), from a metre out; else, far off, its direction.
bool aim_uv(out float2 uv) {
    uv = float2(0.5, 0.5);
    const uint STEPS = 96u;
    // In inverse distance, a metre to some kilometres.
    float last = 1.0;
    bool front = false;
    [loop] for (uint i = 0u; i < STEPS; i++) {
        float f = 1.0 - float(i) / float(STEPS);
        float w = max(f * f, 1e-4);
        float2 at;
        bool inside;
        bool behind_ = aim_behind(1.0 / w, at, inside);
        if (behind_ && front) {
            float lo = w;
            float hi = last;
            uv = at;
            [unroll] for (uint k = 0u; k < 10u; k++) {
                float mid = 0.5 * (lo + hi);
                float2 m;
                bool in_;
                if (aim_behind(1.0 / mid, m, in_)) {
                    lo = mid;
                    uv = m;
                } else {
                    hi = mid;
                }
            }
            return true;
        }
        front = inside && !behind_;
        last = w;
    }
    float3 far_ = AIM_O + normalize(AIM_D) * 1e5;
    return projected(far_, uv);
}

// Cover: how much of the picture's middle the interface covers, and where
// the controller's ray meets the picture.
float4 coverage(Corner c) : SV_Target {
    float2 aim = float2(0.5, 0.5);
    float met = 0.0;
    if (AIM_ON) {
        met = aim_uv(aim) ? 1.0 : 0.0;
    }
    uint n = 0u;
    [loop] for (uint j = 0u; j < 12u; j++) {
        [loop] for (uint i = 0u; i < 20u; i++) {
            float2 uv = float2(0.2 + 0.6 * (float(i) + 0.5) / 20.0, 0.15 + 0.7 * (float(j) + 0.5) / 12.0);
            if (hud_at(uv).a > 0.3) {
                n++;
            }
        }
    }
    return float4(float(n) / 240.0, aim, met);
}

// Prep: the picture's distance at each of its pixels.
float prep(Corner c) : SV_Target {
    if (USE_BARE != 0u && !HUD_APART) {
        float3 apart = abs(full.SampleLevel(smooth, c.uv, 0).rgb - bare.SampleLevel(smooth, c.uv, 0).rgb);
        if (max(apart.r, max(apart.g, apart.b)) > HUD_THRESHOLD) {
            return HUD_Z;
        }
    }
    // The depth's four pixels around this one (the depth is at the
    // title's render size, often half the picture's), each with the
    // picture's colour where it stands. Where they agree (one surface),
    // their distances blended, so slopes run smoothly; where they do not
    // (an edge), the distance of the one whose colour is this pixel's, so
    // that the edges in distance are where the picture's are.
    float2 r = c.uv * RENDER - 0.5;
    int2 base = int2(floor(r));
    float2 f = r - float2(base);
    float3 me = USE_BARE != 0u ? bare.SampleLevel(smooth, c.uv, 0).rgb : full.SampleLevel(smooth, c.uv, 0).rgb;
    float z[4];
    float apart[4];
    [unroll] for (uint k = 0u; k < 4u; k++) {
        int2 t = clamp(base + int2(k & 1u, k >> 1u), int2(0, 0), int2(RENDER) - 1);
        float2 tuv = (float2(t) + 0.5) / RENDER;
        float3 there = USE_BARE != 0u ? bare.SampleLevel(smooth, tuv, 0).rgb : full.SampleLevel(smooth, tuv, 0).rgb;
        float3 a = abs(there - me);
        apart[k] = a.r + a.g + a.b;
        z[k] = distance_at(depth.Load(int3(t, 0)));
    }
    float nearest = min(min(z[0], z[1]), min(z[2], z[3]));
    float farthest = max(max(z[0], z[1]), max(z[2], z[3]));
    // One surface (the distances close, whatever its texture): blended.
    // Never across a jump, even where the colours are alike, which would
    // make up distances between the two that nothing is at.
    if (farthest <= nearest * 1.1 + 0.05) {
        return lerp(lerp(z[0], z[1], f.x), lerp(z[2], z[3], f.x), f.y);
    }

    // The closest in colour, the nearer in place on a tie.
    float2 w = float2(1.0 - f.x, f.x);
    float2 h = float2(1.0 - f.y, f.y);
    float best = 1e30;
    float found = z[0];
    [unroll] for (uint k = 0u; k < 4u; k++) {
        float score = apart[k] + 0.02 * (1.0 - w[k & 1u] * h[k >> 1u]);
        if (score < best) {
            best = score;
            found = z[k];
        }
    }
    return found;
}


// The picture's point for a point `v` of the camera's space (x right, y
// up, z back), and whether it is in the picture.
bool projected(float3 v, out float2 uv) {
    uv = float2(0.0, 0.0);
    if (v.z > -1e-4) {
        return false;
    }
    float2 t = v.xy / -v.z;
    uv = float2(0.5 + t.x / (2.0 * SRC_TAN.x), 0.5 - t.y / (2.0 * SRC_TAN.y));
    return all(uv >= 0.0) && all(uv <= 1.0);
}

// The picture's point for a point `v` in front of the camera, in pixels,
// in or out of the picture.
float2 to_pixel(float3 v) {
    float2 t = v.xy / max(-v.z, 1e-4);
    return float2(0.5 + t.x / (2.0 * SRC_TAN.x), 0.5 - t.y / (2.0 * SRC_TAN.y)) * PIC;
}

// Whether the picture's distance `z` is farther than a near surface at
// `near_z` by more than a step of the same surface could be.
bool beyond(float z, float near_z) {
    return z > near_z * 1.04 + 0.05;
}

// Where to show, for a ray that met the picture's surface only at a jump
// in depth (at `uv`, the near surface there `near_z` away, the ray's point
// `w` along it): what the eye sees there, behind the near thing, the
// picture never saw. Rather than the near thing's edge stretched over it,
// the far surface beside the edge, mirrored into the gap: the edge is
// found back along the line the ray's point takes through the picture (it
// came from there), and the gap's point as far from the edge on the far
// side as the ray's hidden point lies under the near thing.
float2 gap_uv(float3 o, float3 d, float w, float2 uv, float near_z) {
    if (d.z >= -1e-4) {
        return uv;
    }
    float2 px = uv * PIC;
    // The line the ray's point takes in the picture as it goes farther.
    float2 e = to_pixel(o + d / (0.5 * w)) - px;
    float len = length(e);
    if (len < 1e-3) {
        return uv;
    }
    e /= len;
    // Back along it to the far surface.
    float far_z = 0.0;
    float2 edge = px;
    [loop] for (uint k = 1u; k <= 16u; k++) {
        float2 q = px - e * float(k);
        if (any(q < 0.0) || any(q >= PIC)) {
            break;
        }
        float z = zmap.Load(int3(int2(q), 0));
        if (beyond(z, near_z)) {
            far_z = z;
            edge = q;
            break;
        }
    }
    if (far_z <= 0.0) {
        return uv;
    }
    // Past the edge's blend of the two, the hidden point's depth into the
    // near thing mirrored to the far side; just past the edge if that is
    // not the far surface.
    float2 hidden = to_pixel(o + d * ((far_z + o.z) / -d.z));
    float into = max(dot(hidden - edge, e), 0.0);
    // Up to 3 pixels past the edge's blend, less for a gap narrower than that.
    float pad = min(3.0, 1.0 + into);
    float2 s = edge - e * (into + pad);
    if (any(s < 0.0) || any(s >= PIC) || !beyond(zmap.Load(int3(int2(s), 0)), near_z)) {
        s = clamp(edge - e * pad, 0.0, PIC - 1.0);
    }

    return s / PIC;
}

float2 equirect(float3 w) {
    w = normalize(w);
    return float2(atan2(w.y, w.x) / (2.0 * PI) + 0.5, 0.5 - asin(clamp(w.z, -1.0, 1.0)) / PI);
}

// Panorama: the colour without the interface, where the picture sees.
float4 panorama(Corner c) : SV_Target {
    float lon = (c.uv.x - 0.5) * 2.0 * PI;
    float lat = (0.5 - c.uv.y) * PI;
    float3 w = float3(cos(lat) * cos(lon), cos(lat) * sin(lon), sin(lat));
    float3 v = float3(dot(w, AXIS_RIGHT), dot(w, AXIS_UP), dot(w, AXIS_BACK));
    float2 uv;
    if (!projected(v, uv) || any(uv < 0.003) || any(uv > 0.997)) {
        discard;
    }
    float3 rgb = USE_BARE != 0u ? bare.SampleLevel(smooth, uv, 0).rgb : full.SampleLevel(smooth, uv, 0).rgb;
    return float4(decode(rgb), 1.0);
}

// The interface's panel: the interface where the panel shows it.
float4 hud(Corner c) : SV_Target {
    if (!(panel_region(c.uv) || menu())) {
        return float4(0.0, 0.0, 0.0, 0.0);
    }
    return hud_at(c.uv);
}

// Whether the ray's point at inverse distance `w` is at or behind the
// picture's surface there.
bool behind(float3 o, float3 d, float w, out float2 uv) {
    float3 p = o + d / w;
    if (!projected(p, uv)) {
        return false;
    }
    int2 at = int2(min(uv * PIC, PIC - 1.0));
    return -p.z >= zmap.Load(int3(at, 0));
}

// Whether the ray's point at inverse distance `w` is in the picture, in
// front of its surface there.
bool in_front(float3 o, float3 d, float w) {
    float3 p = o + d / w;
    float2 uv;
    if (!projected(p, uv)) {
        return false;
    }
    int2 at = int2(min(uv * PIC, PIC - 1.0));
    return -p.z < zmap.Load(int3(at, 0));
}

float4 view(Corner c) : SV_Target {
    float3 de = float3(lerp(EYE_TAN.x, EYE_TAN.y, c.uv.x), lerp(EYE_TAN.z, EYE_TAN.w, c.uv.y), -1.0);
    float3 d = float3(dot(ROT0, de), dot(ROT1, de), dot(ROT2, de));
    float3 o = ORIGIN;
    const uint STEPS = MARCH_STEPS;
    float last = W_MAX;
    float hit = -1.0;
    float2 uv;
    [loop] for (uint i = 0u; i < STEPS; i++) {
        // Squared, for more steps far off; the last one some kilometres out.
        float f = 1.0 - float(i) / float(STEPS);
        float w = max(W_MAX * f * f, 1e-4);
        if (behind(o, d, w, uv)) {
            hit = w;
            break;
        }
        last = w;
    }
    // Not `hit < 0.0 && behind(...)`: HLSL's && does not short-circuit, and
    // the call would leave `uv` at the far point for every ray, which the
    // refinement below does not always replace (a step that lands just
    // behind the surface): a seam at each step's distance.
    if (hit < 0.0) {
        if (behind(o, d, 1e-5, uv)) {
            hit = 1e-5;
        }
    }
    if (hit < 0.0) {
        // Farther than every step: the sky (the far plane, endlessly far),
        // the same from wherever along the ray's direction it is seen.
        float2 sky;
        if (projected(d, sky) && zmap.Load(int3(int2(min(sky * PIC, PIC - 1.0)), 0)) >= 1e4) {
            return float4(decode(scene_at(sky)), 1.0);
        }
    }

    if (hit > 0.0) {
        float lo = hit;
        float hi = last;
        [unroll] for (uint k = 0u; k < 10u; k++) {
            float mid = 0.5 * (lo + hi);
            float2 at;
            if (behind(o, d, mid, at)) {
                lo = mid;
                uv = at;
            } else {
                hi = mid;
            }
        }
        // A ray that comes into the picture already behind its surface
        // went behind something the picture does not show: not a hit.
        if (in_front(o, d, hi) || hi >= W_MAX) {
            // Over another picture: a ray that crossed the surface at a jump
            // in depth (an edge, with what is behind it not in this
            // picture) is not a hit either; the other picture shows it.
            float3 p = o + d / lo;
            int2 at = int2(min(uv * PIC, PIC - 1.0));
            float surface = zmap.Load(int3(at, 0));
            // Behind it by more than a step of one surface could be, and
            // more than the refinement leaves unknown (the distance between
            // its last points, metres far off): a jump in depth.
            float3 q = o + d / hi;
            float unknown = max(q.z - p.z, 0.0);
            bool seen = -p.z - surface <= 0.04 * surface + 0.05 + unknown;
            if (!seen && !OVERLAY) {
                // Alone: the far surface beside the jump fills the gap.
                uv = gap_uv(o, d, lo, uv, surface);
                seen = true;
            }
            if (seen) {
                return float4(decode(scene_at(uv)), 1.0);
            }

        }
    }
    if (OVERLAY) {
        discard;
    }
    // Outside the picture: what was seen there last, dimmed.
    if (FILL > 0.0) {
        float3 w = d.x * AXIS_RIGHT + d.y * AXIS_UP + d.z * AXIS_BACK;
        float4 seen = pano.SampleLevel(around, equirect(w), 0);
        if (seen.a > 0.5) {
            return float4(seen.rgb * FILL, 1.0);
        }
    }
    return float4(0.0, 0.0, 0.0, 1.0);
}
"#;

/// The draws' constants, as the shader's thirteen `float4`s.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Params(
    // Read by the GPU, through a pointer to the whole.
    #[allow(dead_code)] pub [[f32; 4]; 15],
);
const PARAMS: u32 = 60;
const _: () = assert!(size_of::<Params>() == PARAMS as usize * 4);

/// What the drawing of a picture takes, the same for both eyes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Common {
    pub mode: u32,
    pub paper_white: f32,
    pub use_bare: bool,
    pub hud_threshold: f32,
    pub render: [f32; 2],
    pub near: f32,
    pub far: f32,
    pub inverted: bool,
    /// The interface's distance, in the picture's (scaled) metres.
    pub hud_z: f32,
    /// Tangents of half the picture's horizontal and vertical field of view.
    pub src_tan: [f32; 2],
    /// The camera's right, up and back in the title's world (Z up).
    pub axes: [[f32; 3]; 3],
    /// How bright what was seen last is shown (0: not at all).
    pub fill: f32,
    /// The picture's size.
    pub picture: [f32; 2],
    /// The interface is drawn apart, on its panel: the scene is made from
    /// the colour without it where the panel shows it (the picture must
    /// have that colour).
    pub hud_apart: bool,
    /// The picture has the interface alone (set by [`View::draw`]).
    pub has_ui: bool,
    /// The title shows an interface over the whole picture that the
    /// coverage may not tell: all of it on the panel.
    pub whole_hud: bool,
    /// The right controller's ray in the camera's space (its place, scaled
    /// metres, and direction), while it steers the title's aim: the
    /// crosshair is moved to where it meets the picture (with `hud_apart`).
    pub crosshair: Option<([f32; 3], [f32; 3])>,
}

/// One eye: its rectangle in the swapchain image, the tangents of its
/// field of view (left, right, up, down), its turn relative to the
/// camera's (the rows of a matrix taking the eye's directions to the
/// camera's) and its place in the camera's space (scaled metres).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Eye {
    pub rect: [u32; 4],
    pub tan: [f32; 4],
    pub rows: [[f32; 3]; 3],
    pub origin: [f32; 3],
    /// Drawn over what the eye shows already (from its own, older picture):
    /// only where this picture truly shows what the eye sees.
    pub overlay: bool,
}

/// Inverse of the nearest distance a ray looks for a point at (0.1 m).
const W_MAX: f32 = 10.0;

fn params(c: &Common, eye: Option<&Eye>) -> Params {
    let mut g = [[0f32; 4]; 15];
    let bits = |v: u32| f32::from_bits(v);
    g[0] = [
        bits(c.mode),
        c.paper_white,
        bits(u32::from(c.use_bare)),
        c.hud_threshold,
    ];
    g[1] = [c.render[0], c.render[1], c.near, c.far];
    g[2] = [
        bits(u32::from(c.inverted)),
        c.hud_z,
        c.src_tan[0],
        c.src_tan[1],
    ];
    if let Some(eye) = eye {
        g[3] = eye.tan;
        for (row, r) in g[4..7].iter_mut().zip(eye.rows) {
            *row = [r[0], r[1], r[2], 0.0];
        }
        g[7] = [eye.origin[0], eye.origin[1], eye.origin[2], W_MAX];
    }
    for (row, a) in g[8..11].iter_mut().zip(c.axes) {
        *row = [a[0], a[1], a[2], 0.0];
    }
    // Fewer steps where the eye is near the picture's camera (the title's
    // camera moved with the head leaves only the eyes' spacing): the
    // surface moves little across the picture then.
    let steps = eye.map_or(64u32, |e| {
        let n = (e.origin[0] * e.origin[0] + e.origin[1] * e.origin[1] + e.origin[2] * e.origin[2])
            .sqrt();
        (16.0 + n * 100.0).clamp(16.0, 64.0) as u32
    });
    let fill = if eye.is_some_and(|e| e.overlay) {
        -1.0
    } else {
        c.fill
    };
    g[11] = [fill, bits(steps), c.picture[0], c.picture[1]];
    g[12] = [
        bits(u32::from(c.hud_apart) | u32::from(c.has_ui) << 1 | u32::from(c.whole_hud) << 2),
        0.0,
        0.0,
        0.0,
    ];
    if let Some((o, d)) = c.crosshair {
        g[13] = [o[0], o[1], o[2], 1.0];
        g[14] = [d[0], d[1], d[2], 0.0];
    }
    Params(g)
}

/// The cover's format: its coverage and where the controller's ray meets
/// the picture.
const COVER_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R32G32B32A32_FLOAT;

/// The panorama's size: about 11 pixels a degree across.
const PANORAMA: (u32, u32) = (4096, 2048);
const PANORAMA_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;

pub(crate) struct View {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    sent: u64,
    event: HANDLE,
    root: ID3D12RootSignature,
    prep: ID3D12PipelineState,
    panorama: ID3D12PipelineState,
    view: ID3D12PipelineState,
    hud: ID3D12PipelineState,
    coverage: ID3D12PipelineState,
    /// Each picture slot's coverage of its middle by the interface (1x1).
    covers: [ID3D12Resource; 2],
    views: ID3D12DescriptorHeap,
    step: u32,
    targets: ID3D12DescriptorHeap,
    rtv_step: u32,
    format: DXGI_FORMAT,
    /// The picture's distances, and the size it was made for.
    /// Each picture slot's distances (`draw`'s `slot`: one per eye when
    /// the title draws them in turn), and the picture each was made for.
    zmap: [Option<(ID3D12Resource, (u32, u32))>; 2],
    /// The serial of the picture whose distances (and panorama) are made.
    prepped: [u64; 2],
    pano: ID3D12Resource,
    /// The panorama was cleared (at the first draw).
    pano_cleared: bool,
    reading: Vec<ID3D12Resource>,
}

fn committed(
    device: &ID3D12Device,
    size: (u32, u32),
    format: DXGI_FORMAT,
) -> windows::core::Result<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: u64::from(size.0),
        Height: size.1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
    };
    let mut texture: Option<ID3D12Resource> = None;
    // SAFETY: plain resource creation with valid descriptions.
    unsafe {
        device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_COMMON,
            None,
            &mut texture,
        )?;
    }
    texture.ok_or_else(windows::core::Error::empty)
}

impl View {
    pub(crate) fn new(
        device: &ID3D12Device,
        queue: &ID3D12CommandQueue,
        format: DXGI_FORMAT,
    ) -> windows::core::Result<View> {
        use windows::core::s;
        let range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 8,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
        };
        let root_params = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: 1,
                        pDescriptorRanges: &range,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Constants: D3D12_ROOT_CONSTANTS {
                        ShaderRegister: 0,
                        RegisterSpace: 0,
                        Num32BitValues: PARAMS,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            },
        ];
        let clamped = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
            MaxLOD: f32::MAX,
            ShaderRegister: 0,
            RegisterSpace: 0,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            ..Default::default()
        };
        // Around the panorama's longitude.
        let samplers = [
            clamped,
            D3D12_STATIC_SAMPLER_DESC {
                AddressU: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                ShaderRegister: 1,
                ..clamped
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: root_params.len() as u32,
            pParameters: root_params.as_ptr(),
            NumStaticSamplers: samplers.len() as u32,
            pStaticSamplers: samplers.as_ptr(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let vs = crate::host::compile(SOURCE, s!("corner"), s!("vs_5_1"))?;
        let prep_ps = crate::host::compile(SOURCE, s!("prep"), s!("ps_5_1"))?;
        let pano_ps = crate::host::compile(SOURCE, s!("panorama"), s!("ps_5_1"))?;
        let view_ps = crate::host::compile(SOURCE, s!("view"), s!("ps_5_1"))?;
        let hud_ps = crate::host::compile(SOURCE, s!("hud"), s!("ps_5_1"))?;
        let cover_ps = crate::host::compile(SOURCE, s!("coverage"), s!("ps_5_1"))?;
        // SAFETY: descriptions point at live data through each call; the
        // blob's bytes are used before it is dropped.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(
                blob.GetBufferPointer().cast::<u8>(),
                blob.GetBufferSize(),
            );
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let pipeline =
                |ps: &[u8], target: DXGI_FORMAT| -> windows::core::Result<ID3D12PipelineState> {
                    let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE {
                        pShaderBytecode: bytes.as_ptr().cast(),
                        BytecodeLength: bytes.len(),
                    };
                    let mut blending = D3D12_BLEND_DESC::default();
                    blending.RenderTarget[0].RenderTargetWriteMask =
                        D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
                    let mut formats = [DXGI_FORMAT_UNKNOWN; 8];
                    formats[0] = target;
                    device.CreateGraphicsPipelineState(&D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::transmute_copy(&root),
                        VS: code(&vs[..]),
                        PS: code(ps),
                        BlendState: blending,
                        SampleMask: u32::MAX,
                        RasterizerState: D3D12_RASTERIZER_DESC {
                            FillMode: D3D12_FILL_MODE_SOLID,
                            CullMode: D3D12_CULL_MODE_NONE,
                            DepthClipEnable: true.into(),
                            ..Default::default()
                        },
                        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                        NumRenderTargets: 1,
                        RTVFormats: formats,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        ..Default::default()
                    })
                };
            let prep = pipeline(&prep_ps, DXGI_FORMAT_R32_FLOAT)?;
            let panorama = pipeline(&pano_ps, PANORAMA_FORMAT)?;
            let view = pipeline(&view_ps, format)?;
            let hud = pipeline(&hud_ps, format)?;
            let coverage = pipeline(&cover_ps, COVER_FORMAT)?;
            let views: ID3D12DescriptorHeap =
                device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: 8,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })?;
            let targets: ID3D12DescriptorHeap =
                device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 5,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                    NodeMask: 0,
                })?;
            let allocator: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            list.Close()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            let event = CreateEventW(None, false, false, None)?;
            let pano = committed(device, PANORAMA, PANORAMA_FORMAT)?;
            let covers = [
                committed(device, (1, 1), COVER_FORMAT)?,
                committed(device, (1, 1), COVER_FORMAT)?,
            ];
            Ok(View {
                device: device.clone(),
                queue: queue.clone(),
                allocator,
                list,
                fence,
                sent: 0,
                event,
                root,
                prep,
                panorama,
                view,
                hud,
                coverage,
                covers,
                step: device
                    .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV),
                rtv_step: device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV),
                views,
                targets,
                format,
                zmap: [None, None],
                prepped: [0; 2],
                pano,
                pano_cleared: false,
                reading: Vec::new(),
            })
        }
    }

    /// Waits until the last draw has run.
    pub(crate) fn idle(&mut self) {
        // SAFETY: our fence and event.
        unsafe {
            if self.fence.GetCompletedValue() < self.sent
                && self
                    .fence
                    .SetEventOnCompletion(self.sent, self.event)
                    .is_ok()
            {
                WaitForSingleObject(self.event, 5000);
            }
        }
        self.reading.clear();
    }

    /// Forgets what was seen (the panorama is cleared at the next draw).
    pub(crate) fn forget(&mut self) {
        self.pano_cleared = false;
    }

    /// Records the eyes of `picture` into `image` (a swapchain image in the
    /// render target state), with its distances and the panorama made
    /// first if the picture is new, and submits them. `picture` has depth.
    /// With `hud` (another swapchain image in the render target state, and
    /// its size), the picture's interface alone is drawn into it too
    /// (`picture` must have the colour without the interface).
    pub(crate) fn draw(
        &mut self,
        picture: &Picture,
        common: &Common,
        image: &ID3D12Resource,
        eyes: &[Eye],
        slot: usize,
        hud: Option<(&ID3D12Resource, (u32, u32))>,
    ) -> windows::core::Result<()> {
        let slot = slot.min(1);
        let Some(depth) = picture.depth.as_ref() else {
            return Ok(());
        };
        self.idle();
        let size = (picture.width, picture.height);
        if self.zmap[slot].as_ref().is_none_or(|z| z.1 != size) {
            self.zmap[slot] = Some((committed(&self.device, size, DXGI_FORMAT_R32_FLOAT)?, size));
            self.prepped[slot] = 0;
        }
        let Some((zmap, _)) = self.zmap[slot].clone() else {
            return Ok(());
        };
        let fresh = self.prepped[slot] != picture.serial;
        let bare = picture.bare.as_ref().unwrap_or(&picture.texture);
        let srv = |texture: &ID3D12Resource, format: DXGI_FORMAT, at: u32| {
            let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                        ..Default::default()
                    },
                },
            };
            // SAFETY: a slot of our heap and a live texture.
            unsafe {
                let mut cpu = self.views.GetCPUDescriptorHandleForHeapStart();
                cpu.ptr += (at * self.step) as usize;
                self.device
                    .CreateShaderResourceView(texture, Some(&view), cpu);
            }
        };
        let common = &Common {
            has_ui: picture.interface.is_some(),
            ..*common
        };
        let cover = self.covers[slot].clone();
        srv(&picture.texture, picture.format, 0);
        srv(bare, picture.format, 1);
        srv(&depth.texture, depth.view_format, 2);
        srv(&zmap, DXGI_FORMAT_R32_FLOAT, 3);
        srv(&self.pano, PANORAMA_FORMAT, 4);
        srv(&picture.texture, picture.format, 5);
        match &picture.interface {
            Some((ui, format)) => srv(ui, *format, 6),
            None => srv(bare, picture.format, 6),
        }
        srv(&cover, COVER_FORMAT, 7);
        let rtv = |texture: &ID3D12Resource, format: DXGI_FORMAT, at: u32| {
            let view = D3D12_RENDER_TARGET_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_RENDER_TARGET_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_RTV {
                        MipSlice: 0,
                        PlaneSlice: 0,
                    },
                },
            };
            // SAFETY: a slot of our heap and a live texture.
            unsafe {
                let mut cpu = self.targets.GetCPUDescriptorHandleForHeapStart();
                cpu.ptr += (at * self.rtv_step) as usize;
                self.device
                    .CreateRenderTargetView(texture, Some(&view), cpu);
                cpu
            }
        };
        let image_target = rtv(image, self.format, 0);
        let z_target = rtv(&zmap, DXGI_FORMAT_R32_FLOAT, 1);
        let pano_target = rtv(&self.pano, PANORAMA_FORMAT, 2);
        let hud_target = hud.map(|(texture, size)| (rtv(texture, self.format, 3), size));
        let cover_target = rtv(&cover, COVER_FORMAT, 4);

        // What the picture's passes read, once each.
        let mut sources = vec![picture.texture.clone()];
        if !sources.iter().any(|t| t.as_raw() == bare.as_raw()) {
            sources.push(bare.clone());
        }
        sources.push(depth.texture.clone());
        if let Some((ui, _)) = &picture.interface {
            sources.push(ui.clone());
        }
        let whole = |list: &ID3D12GraphicsCommandList, size: (u32, u32)| {
            // SAFETY: an open list.
            unsafe {
                list.RSSetViewports(&[D3D12_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: size.0 as f32,
                    Height: size.1 as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                }]);
                list.RSSetScissorRects(&[RECT {
                    left: 0,
                    top: 0,
                    right: size.0 as i32,
                    bottom: size.1 as i32,
                }]);
            }
        };
        let fill = common.fill > 0.0;
        // SAFETY: our own list, allocator, heaps and pipelines; live
        // resources in the states named; the allocator's last list has run.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, &self.view)?;
            let list = &self.list;
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetGraphicsRootSignature(&self.root);
            list.SetGraphicsRootDescriptorTable(0, self.views.GetGPUDescriptorHandleForHeapStart());
            list.IASetPrimitiveTopology(
                windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY(4),
            );
            let to_read: Vec<_> = sources
                .iter()
                .map(|t| {
                    transition(
                        t,
                        D3D12_RESOURCE_STATE_COMMON,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    )
                })
                .collect();
            list.ResourceBarrier(&to_read);
            let constants = params(common, None);
            list.SetGraphicsRoot32BitConstants(1, PARAMS, std::ptr::from_ref(&constants).cast(), 0);
            if fresh && (common.hud_apart || common.crosshair.is_some()) {
                list.ResourceBarrier(&[transition(
                    &cover,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                )]);
                list.SetPipelineState(&self.coverage);
                list.OMSetRenderTargets(1, Some(&cover_target), false, None);
                whole(list, (1, 1));
                list.DrawInstanced(3, 1, 0, 0);
                list.ResourceBarrier(&[transition(
                    &cover,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_COMMON,
                )]);
            }
            if fresh {
                list.ResourceBarrier(&[transition(
                    &zmap,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                )]);
                list.SetPipelineState(&self.prep);
                list.OMSetRenderTargets(1, Some(&z_target), false, None);
                whole(list, size);
                list.DrawInstanced(3, 1, 0, 0);
                list.ResourceBarrier(&[transition(
                    &zmap,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_COMMON,
                )]);
            }
            if (fresh && fill) || !self.pano_cleared {
                list.ResourceBarrier(&[transition(
                    &self.pano,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                )]);
                if !self.pano_cleared {
                    list.ClearRenderTargetView(pano_target, &[0.0; 4], None);
                    self.pano_cleared = true;
                }
                if fill {
                    list.SetPipelineState(&self.panorama);
                    list.OMSetRenderTargets(1, Some(&pano_target), false, None);
                    whole(list, PANORAMA);
                    list.DrawInstanced(3, 1, 0, 0);
                }
                list.ResourceBarrier(&[transition(
                    &self.pano,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_COMMON,
                )]);
            }
            list.ResourceBarrier(&[
                transition(
                    &zmap,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                ),
                transition(
                    &self.pano,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                ),
                transition(
                    &cover,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                ),
            ]);
            list.SetPipelineState(&self.view);
            list.OMSetRenderTargets(1, Some(&image_target), false, None);
            for eye in eyes {
                let [x, y, w, h] = eye.rect;
                let constants = params(common, Some(eye));
                list.SetGraphicsRoot32BitConstants(
                    1,
                    PARAMS,
                    std::ptr::from_ref(&constants).cast(),
                    0,
                );
                list.RSSetViewports(&[D3D12_VIEWPORT {
                    TopLeftX: x as f32,
                    TopLeftY: y as f32,
                    Width: w as f32,
                    Height: h as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                }]);
                list.RSSetScissorRects(&[RECT {
                    left: x as i32,
                    top: y as i32,
                    right: (x + w) as i32,
                    bottom: (y + h) as i32,
                }]);
                list.DrawInstanced(3, 1, 0, 0);
            }
            if let Some((target, size)) = hud_target {
                list.SetPipelineState(&self.hud);
                list.OMSetRenderTargets(1, Some(&target), false, None);
                whole(list, size);
                list.DrawInstanced(3, 1, 0, 0);
            }
            let mut to_rest: Vec<_> = sources
                .iter()
                .map(|t| {
                    transition(
                        t,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_COMMON,
                    )
                })
                .collect();
            to_rest.push(transition(
                &zmap,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                D3D12_RESOURCE_STATE_COMMON,
            ));
            to_rest.push(transition(
                &self.pano,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                D3D12_RESOURCE_STATE_COMMON,
            ));
            to_rest.push(transition(
                &cover,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                D3D12_RESOURCE_STATE_COMMON,
            ));

            list.ResourceBarrier(&to_rest);
            list.Close()?;
            self.queue
                .ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>()?)]);
            self.sent += 1;
            self.queue.Signal(&self.fence, self.sent)?;
        }
        self.prepped[slot] = picture.serial;
        sources.push(zmap);
        sources.push(self.pano.clone());
        self.reading = sources;
        Ok(())
    }
}

impl Drop for View {
    fn drop(&mut self) {
        self.idle();
        // SAFETY: our event, no longer waited on.
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}

#[cfg(test)]
#[path = "view_hardware_test.rs"]
mod hardware_test;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_immersive_draws_compile() {
        use windows::core::s;
        for (entry, profile) in [
            (s!("corner"), s!("vs_5_1")),
            (s!("prep"), s!("ps_5_1")),
            (s!("panorama"), s!("ps_5_1")),
            (s!("view"), s!("ps_5_1")),
        ] {
            crate::host::compile(SOURCE, entry, profile).expect("immersive shader");
        }
    }

    #[test]
    fn constants_land_where_the_shader_reads_them() {
        let common = Common {
            mode: 2,
            paper_white: 200.0,
            use_bare: true,
            hud_threshold: 0.03,
            render: [1920.0, 1080.0],
            near: 0.1,
            far: 1e9,
            inverted: true,
            hud_z: 2.5,
            src_tan: [0.8, 0.45],
            axes: [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]],
            fill: 0.6,
            picture: [3840.0, 2160.0],
            hud_apart: false,
            has_ui: false,
            whole_hud: false,
            crosshair: None,
        };
        let eye = Eye {
            rect: [0, 0, 10, 10],
            tan: [-1.0, 1.1, 1.2, -1.3],
            rows: [[1.0, 2.0, 3.0]; 3],
            origin: [0.5, 0.6, 0.7],
            overlay: false,
        };
        let Params(g) = params(&common, Some(&eye));
        assert_eq!(g[0][0].to_bits(), 2);
        assert_eq!(g[0][2].to_bits(), 1);
        assert_eq!(g[2][0].to_bits(), 1);
        assert_eq!(g[2][2..], [0.8, 0.45]);
        assert_eq!(g[3], [-1.0, 1.1, 1.2, -1.3]);
        assert_eq!(g[7], [0.5, 0.6, 0.7, W_MAX]);
        assert_eq!(g[10][..3], [0.0, -1.0, 0.0]);
        assert_eq!([g[11][0], g[11][2], g[11][3]], [0.6, 3840.0, 2160.0]);
        // A metre from the picture's camera: every step; at the eyes'
        // spacing only: the fewest.
        assert_eq!(g[11][1].to_bits(), 64);
        let near = Eye {
            origin: [0.032, 0.0, 0.0],
            ..eye
        };
        let Params(g) = params(&common, Some(&near));
        assert_eq!(g[11][1].to_bits(), 19);
    }
}
