import QtQuick
import "Motion.js" as Motion

// One spring for a value. Set `preset`, call go(target) and bind to `value`; calling go() again in mid-flight
// keeps the position and the speed (it never jumps and never restarts from rest). It runs on the real frame
// time (FrameAnimation) and the clock stops when the spring rests, so an idle surface draws no frames.
//
//   Spring { id: pop; epsilon: 0.001 }      // value 0..1: epsilon is in the value's units (pixels: 0.25)
//   ... scale: 0.94 + 0.06 * pop.value ...  pop.go(1)  /  pop.go(0, "quick")
//
// Reduced motion (set `reduced`, usually from the AnimationDurationFactor): the value jumps to the target and
// `fade` runs 0 -> 1 over 150 ms instead; bind the surface's opacity to it for a cross-fade at the final place.
Item {
    id: root
    visible: false

    property real value: 0
    property real velocity: 0
    property string preset: "standard"
    property real epsilon: 0.25
    property bool reduced: false
    readonly property real fade: _fade
    readonly property bool running: clock.running
    readonly property real target: _target
    signal settled()

    property real _target: 0
    property real _fade: 1
    property real _fadeT: 0
    property var _s: ({ x: 0, v: 0 })

    // Retarget. `name` (optional) picks the preset for this move only, e.g. go(0, "quick") to close fast.
    function go(target, name) {
        if (name !== undefined) preset = name
        _target = target
        if (reduced) {
            _s.x = target; _s.v = 0; value = target; velocity = 0
            _fadeT = 0; _fade = 0
            clock.running = true
            return
        }
        _s.x = value; _s.v = velocity
        clock.running = true
    }
    // Give it a push (value units per second) without moving the target: a wiggle that dies out, like the
    // "shake" preset. Does nothing in reduced motion.
    function kick(v) {
        if (reduced) return
        _s.x = value; _s.v = v; velocity = v
        clock.running = true
    }
    // Put it at rest on `v` with no movement (a reset before the surface is shown).
    function snapTo(v) {
        clock.running = false
        _target = v; value = v; velocity = 0; _s.x = v; _s.v = 0; _fade = 1
    }

    FrameAnimation {
        id: clock
        onTriggered: {
            var dt = frameTime
            if (!(dt > 0)) dt = 1 / 60                  // the first frame has no previous one
            if (root.reduced) {
                root._fadeT += dt * 1000
                root._fade = Math.min(1, root._fadeT / Motion.REDUCED_MS)
                if (root._fade >= 1) { clock.running = false; root.settled() }
                return
            }
            var p = Motion.preset(root.preset)
            Motion.step(root._s, root._target, p.k, p.c, dt)
            if (Motion.atRest(root._s, root._target, p.k, root.epsilon)) {
                root._s.x = root._target; root._s.v = 0
                root.value = root._target; root.velocity = 0
                clock.running = false
                root.settled()
            } else {
                root.value = root._s.x; root.velocity = root._s.v
            }
        }
    }
}
