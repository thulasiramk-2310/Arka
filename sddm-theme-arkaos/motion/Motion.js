.pragma library
// Nizho motion: one damped spring (mass 1) stepped with the real frame time. Shared by every QML surface
// that wants to move; see Spring.qml. The step is exact (a closed form, not Euler), so a stiff spring stays
// stable on a long frame, and a retarget keeps position AND velocity.
//
// Presets as stiffness k and damping c (WWDC 2023: k = (2 pi / d)^2, c = 4 pi (1 - bounce) / d):
//   quick     0.20 s, no bounce   hover plates, toggles, small moves          (settles in about 240 ms)
//   standard  0.30 s, no bounce   popups, panels, edge reveals                (about 360 ms)
//   gentle    0.42 s, no bounce   large surfaces                              (about 500 ms)
//   release   0.40 s, bounce 0.12 only after a flick that had momentum        (about 330 ms)
// "Settles" = stays within 0.5 of a move of 100.
var PRESETS = {
    quick:    { k: 987, c: 62.8 },
    standard: { k: 439, c: 41.9 },
    gentle:   { k: 224, c: 29.9 },
    release:  { k: 247, c: 27.6 },
    // Not a movement preset: a lively, damped wiggle for "no" (the wrong-password shake), about 8 Hz, gone in
    // 300 ms. Start it with Spring.kick(), not go().
    shake:    { k: 2500, c: 25 }
}
// Reduced motion: no movement, a 150 ms cross-fade at the final place.
var REDUCED_MS = 150

function preset(name) { return PRESETS[name] || PRESETS.standard }

// A spring state is { x, v }. Moves it dt seconds towards `target`; returns the same object.
function step(s, target, k, c, dt) {
    if (!(dt > 0)) return s
    if (dt > 0.1) dt = 0.1            // a stalled frame must not throw the spring
    var w = Math.sqrt(k), z = c / (2 * w)
    var d0 = s.x - target, v0 = s.v, d, v
    if (Math.abs(z - 1) < 0.002) {    // critically damped (the Quick, Standard and Gentle presets)
        var e = Math.exp(-w * dt), b = v0 + w * d0
        d = (d0 + b * dt) * e
        v = (b - w * (d0 + b * dt)) * e
    } else if (z < 1) {               // under-damped (Release)
        var wd = w * Math.sqrt(1 - z * z), zw = z * w
        var ee = Math.exp(-zw * dt), cs = Math.cos(wd * dt), sn = Math.sin(wd * dt)
        var C = (v0 + zw * d0) / wd
        var u = d0 * cs + C * sn
        d = ee * u
        v = ee * (-zw * u + wd * (C * cs - d0 * sn))
    } else {                          // over-damped
        var q = w * Math.sqrt(z * z - 1), r1 = -z * w + q, r2 = -z * w - q
        var A = (v0 - r2 * d0) / (r1 - r2), B = d0 - A
        var e1 = Math.exp(r1 * dt), e2 = Math.exp(r2 * dt)
        d = A * e1 + B * e2
        v = A * r1 * e1 + B * r2 * e2
    }
    s.x = target + d
    s.v = v
    return s
}

// True when the spring is close enough to stop: within `eps` of the target (in the value's own units) and
// not moving faster than eps per time constant. Callers then set the value exactly and stop the clock.
function atRest(s, target, k, eps) {
    return Math.abs(s.x - target) < eps && Math.abs(s.v) < eps * Math.sqrt(k)
}
