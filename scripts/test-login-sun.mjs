// Tests for sddm-theme-arkaos/Sun.js: the sun's height against known values, and the picture it picks.
// Run: node scripts/test-login-sun.mjs
import assert from "node:assert"
import { readFileSync } from "node:fs"

const source = readFileSync(new URL("../sddm-theme-arkaos/Sun.js", import.meta.url), "utf8").replace(".pragma library", "")
const { position, mood } = new Function(source + "; return { position, mood }")()
const near = (got, want, by) => assert.ok(Math.abs(got - want) <= by, `${got} is not within ${by} of ${want}`)

// At noon the sun stands at 90 - latitude + the tilt of that day (23.44 at the solstices).
near(position(new Date("2026-12-21T11:58:00Z"), 51.5, 0).height, 90 - 51.5 - 23.44, 0.2)
near(position(new Date("2026-06-21T12:02:00Z"), 51.5, 0).height, 90 - 51.5 + 23.44, 0.2)
near(position(new Date("2026-03-20T12:07:00Z"), 0, 0).height, 90, 0.6)
assert.equal(position(new Date("2026-06-21T09:00:00Z"), 51.5, 0).rising, true)
assert.equal(position(new Date("2026-06-21T15:00:00Z"), 51.5, 0).rising, false)

// Kolkata, the city India's time zone names, on 13 December (times in IST).
const kolkata = { lat: 22.53, lon: 88.37 }
for (const [time, want] of [["02:00", "Night"], ["07:00", "Morning"], ["12:00", "Day"], ["16:30", "Evening"], ["21:00", "Night"]])
    assert.equal(mood(new Date(`2026-12-13T${time}:00+05:30`), kolkata), want, time)

// No place: the hour decides.
for (const [hour, want] of [[2, "Night"], [7, "Morning"], [12, "Day"], [17, "Evening"], [22, "Night"]])
    assert.equal(mood(new Date(2026, 11, 13, hour), null), want, String(hour))
console.log("ok")
