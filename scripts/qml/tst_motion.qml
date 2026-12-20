import QtQuick
import QtTest
import "../../arka-motion/Motion.js" as Motion
import "../../arka-motion" as NM

// The shared spring: settle time per preset, retarget in mid-flight, reduced motion.
TestCase {
    name: "Motion"
    when: windowShown
    width: 200
    height: 200

    // Milliseconds until the spring stays within 0.5 of a move of 100, stepped at `dt`.
    function settleMs(name, dt) {
        var p = Motion.PRESETS[name], s = { x: 0, v: 0 }, last = 0
        for (var t = dt; t < 3; t += dt) {
            Motion.step(s, 100, p.k, p.c, dt)
            if (Math.abs(s.x - 100) >= 0.5) last = t + dt
        }
        return last * 1000
    }
    function test_settle_times_data() {
        return [ { tag: "quick", want: 240 }, { tag: "standard", want: 360 },
                 { tag: "gentle", want: 500 }, { tag: "release", want: 330 } ]
    }
    function test_settle_times(d) {
        // 1 ms steps, a 120 Hz frame and a 60 Hz frame: the exact step must give the same answer.
        var steps = [0.001, 1 / 120, 1 / 60]
        for (var i = 0; i < steps.length; i++) {
            var ms = settleMs(d.tag, steps[i])
            verify(Math.abs(ms - d.want) <= d.want * 0.10, d.tag + " at dt " + steps[i] + " settled in " + ms + " ms, want " + d.want + " +-10%")
        }
    }
    function test_no_overshoot_without_bounce() {
        var names = ["quick", "standard", "gentle"]
        for (var i = 0; i < names.length; i++) {
            var p = Motion.PRESETS[names[i]], s = { x: 0, v: 0 }, mx = 0
            for (var t = 0; t < 1; t += 1 / 120) { Motion.step(s, 100, p.k, p.c, 1 / 120); mx = Math.max(mx, s.x) }
            verify(mx <= 100.0001, names[i] + " overshot to " + mx)
        }
    }
    function test_release_overshoot_is_small() {
        var p = Motion.PRESETS.release, s = { x: 0, v: 0 }, mx = 0
        for (var t = 0; t < 1; t += 0.001) { Motion.step(s, 100, p.k, p.c, 0.001); mx = Math.max(mx, s.x) }
        verify(mx > 100 && mx < 100.5, "release overshoot " + (mx - 100))
    }
    function test_step_is_exact_for_any_frame_length() {
        var p = Motion.PRESETS.standard, a = { x: 0, v: 0 }, b = { x: 0, v: 0 }
        Motion.step(a, 100, p.k, p.c, 0.05)
        for (var i = 0; i < 50; i++) Motion.step(b, 100, p.k, p.c, 0.001)
        verify(Math.abs(a.x - b.x) < 0.01 && Math.abs(a.v - b.v) < 0.5, a.x + " vs " + b.x)
    }
    function test_retarget_keeps_position_and_velocity() {
        var p = Motion.PRESETS.standard, s = { x: 0, v: 0 }
        for (var i = 0; i < 12; i++) Motion.step(s, 100, p.k, p.c, 1 / 120)
        var x0 = s.x, v0 = s.v
        verify(v0 > 50, "in flight, v " + v0)
        // New target in the other direction: the very next tiny step starts from the same place and speed.
        Motion.step(s, 20, p.k, p.c, 0.0001)
        verify(Math.abs((s.x - x0) - v0 * 0.0001) < 0.005, "position jumped " + (s.x - x0))
        verify(Math.abs(s.v - v0) < v0 * 0.05 + 10, "speed jumped " + v0 + " -> " + s.v)
    }
    function test_zero_and_huge_dt() {
        var p = Motion.PRESETS.quick, s = { x: 5, v: 3 }
        Motion.step(s, 100, p.k, p.c, 0)
        compare(s.x, 5)
        Motion.step(s, 100, p.k, p.c, 5)    // a stalled frame is capped, never a blow-up
        verify(isFinite(s.x) && s.x > 5 && s.x <= 100.5)
    }

    Component { id: springC; NM.Spring { epsilon: 0.001 } }

    function test_spring_item_settles_and_stops() {
        var sp = createTemporaryObject(springC, this)
        sp.go(1, "standard")
        verify(sp.running)
        tryVerify(function() { return !sp.running }, 2000)
        compare(sp.value, 1)
        compare(sp.velocity, 0)
    }
    function test_spring_item_retarget_has_no_jump() {
        var sp = createTemporaryObject(springC, this)
        sp.go(1, "standard")
        tryVerify(function() { return sp.value > 0.2 && sp.value < 0.8 }, 1000)
        var v = sp.value, vel = sp.velocity
        verify(vel > 0)
        sp.go(0)
        compare(sp.value, v)               // the call itself moves nothing
        compare(sp.velocity, vel)          // and keeps the speed
        var seen = sp.value
        tryVerify(function() { return sp.value !== seen }, 500)
        verify(Math.abs(sp.value - v) < 0.1, "moved " + (sp.value - v) + " in one frame")
        tryVerify(function() { return !sp.running }, 2000)
        compare(sp.value, 0)
    }
    function test_spring_item_reduced_is_a_150ms_fade() {
        var sp = createTemporaryObject(springC, this)
        sp.reduced = true
        sp.go(1)
        compare(sp.value, 1)               // no movement: already at the target
        verify(sp.fade < 1)
        tryVerify(function() { return sp.fade >= 1 }, 1000)
        verify(!sp.running)
    }
    function test_snapTo_rests() {
        var sp = createTemporaryObject(springC, this)
        sp.go(1)
        sp.snapTo(0.5)
        verify(!sp.running)
        compare(sp.value, 0.5)
        compare(sp.velocity, 0)
    }
}
