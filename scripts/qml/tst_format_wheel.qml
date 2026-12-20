import QtQuick
import QtTest
import "../../convert/wheel" as FormatWheel

TestCase {
    name: "FormatWheel"
    when: windowShown
    width: 800
    height: 600

    QtObject {
        id: backend
        signal opened(var urls, bool editMode)
        property int calls: 0
        property string operation: ""
        property string chosen: ""
        property var chosenUrls: []
        property real motion: 1
        function animationScale() { return motion }
        function whyUnreadable(urls) {
            return urls.length && String(urls[0]).endsWith("hevc.mov")
                ? "ArkaOS can't read HEVC (H.265): Fedora leaves it out for patent reasons" : ""
        }
        function dark() { return true }
        function sizeText(urls) { return urls.length ? "1.2 MiB" : "" }
        function totalBytes(urls) { return String(urls[0]).indexOf("big") >= 0 ? 30000000 : 1200000 }
        function clearBlur() {}
        function setBlur(cx, cy, outer, inner) {}
        function formatsFor(urls) {
            if (!urls.length) return []
            if (urls.length > 1 && String(urls[0]).endsWith(".txt")) return ["zip-all", "zip"]
            if (String(urls[0]).endsWith(".jpg")) return ["webp", "smaller-image", "zip"]
            if (/\.(heic|xyz)$/i.test(String(urls[0]))) return []
            if (String(urls[0]).endsWith(".mp3")) return ["wav", "zip"]
            if (String(urls[0]).endsWith(".aac")) return ["mp3", "wav", "flac", "ogg", "m4a", "opus", "zip"]
            return ["webp", "pdf"]
        }
        function toolsFor(urls) {
            if (!urls.length) return []
            if (String(urls[0]).endsWith(".mp4")) return ["trim", "smaller", "bleep", "speed"]
            return ["crop", "redact"]
        }
        function convert(format, urls) { calls++; operation = "convert"; chosen = format; chosenUrls = urls }
        function runTool(tool, urls) { calls++; operation = "edit"; chosen = tool; chosenUrls = urls }
    }

    FormatWheel.Wheel {
        id: picker
        // The production backend is a context property; use a fake in this instance.
        property var wheel: backend
        width: 800
        height: 600
    }

    function init() {
        backend.calls = 0
        backend.operation = ""
        backend.chosen = ""
        backend.chosenUrls = []
        picker.open(["file:///tmp/example.png"], false)
    }
    function cleanup() { picker.visible = false; backend.motion = 1 }

    function test_the_ring_grows_in_and_the_slots_arrive_one_after_another() {
        const ring = findChild(picker, "ring")
        picker.open(["file:///tmp/example.png"], false)
        compare(ring.opacity, 0)
        picker.place(400, 300)
        // Not all at once: partway in, the first slot is further along than the last.
        tryVerify(() => picker.reveal > 0.5 && picker.reveal < picker.revealEnd - 0.3, 2000)
        verify(picker.slotIn(0) > picker.slotIn(picker.formats.length - 1))
        tryVerify(() => ring.opacity === 1 && ring.scale === 1 && picker.reveal === picker.revealEnd, 2000)
        compare(picker.slotIn(picker.formats.length - 1), 1)
    }

    function test_speed_asks_how_fast_then_runs_that_speed() {
        picker.open(["file:///tmp/clip.mp4"], true)
        picker.pick(picker.formats.indexOf("speed"), picker.files)
        compare(backend.calls, 0, "the first pick only opens the speed ring")
        compare(picker.formats, ["speed:0.5", "speed:0.75", "speed:1.25", "speed:1.5", "speed:2"])
        compare(picker.label("speed:2"), "Double speed")
        picker.pick(picker.formats.indexOf("speed:2"), picker.files)
        compare(backend.operation, "edit")
        compare(backend.chosen, "speed:2")
    }

    function test_instant_animation_speed_opens_without_motion() {
        backend.motion = 0
        const ring = findChild(picker, "ring")
        picker.open(["file:///tmp/example.png"], false)
        picker.place(400, 300)
        tryVerify(() => ring.opacity === 1 && picker.slotIn(picker.formats.length - 1) === 1, 300)
    }

    function test_more_brings_its_slots_in_again() {
        picker.open(["file:///tmp/clip.aac"], false)
        picker.place(400, 300)
        tryVerify(() => picker.reveal === picker.revealEnd, 2000)
        picker.pick(picker.formats.indexOf("more"), picker.files)
        verify(picker.reveal < picker.revealEnd)
        tryVerify(() => picker.reveal === picker.revealEnd, 2000)
    }

    function drop(urls, raw) {
        return {
            x: picker.cx, y: picker.cy - (picker.innerR + picker.outerR) / 2,
            urls: urls, accepted: false,
            getDataAsString: function (mime) { return raw || "" },
            accept: function (action) { this.accepted = true }
        }
    }

    function test_double_pick_launches_once() {
        picker.pick(0, picker.files)
        picker.pick(0, picker.files)
        compare(backend.calls, 1)
    }
    function test_raw_uri_list_is_used_for_the_actual_conversion() {
        const event = drop([], "# comment\r\nfile:///tmp/example.png\r\n")
        picker.handleDrop(event)
        compare(backend.calls, 1)
        compare(backend.chosenUrls[0], "file:///tmp/example.png")
        verify(event.accepted)
    }
    function test_late_uri_delivery_waits_for_a_choice() {
        picker.open([], false)
        picker.handleDrop(drop([], "file:///tmp/late.png\n"))
        compare(backend.calls, 0)
        compare(picker.clickMode, true)
        compare(picker.files[0], "file:///tmp/late.png")
        picker.pick(0, picker.files)
        compare(backend.calls, 1)
    }
    function test_changed_drop_refreshes_incompatible_formats() {
        picker.handleDrop(drop(["file:///tmp/music.mp3"], ""))
        compare(backend.calls, 0)
        compare(picker.formats[0], "wav")
        picker.pick(0, picker.files)
        compare(backend.chosen, "wav")
        compare(backend.chosenUrls[0], "file:///tmp/music.mp3")
    }
    function test_invalid_selection_and_empty_drop_do_not_launch() {
        picker.pick(-1, picker.files)
        picker.pick(99, picker.files)
        picker.pick(0, [])
        const event = drop([], "")
        picker.handleDrop(event)
        compare(backend.calls, 0)
        verify(!event.accepted)
    }
    function test_off_wheel_drop_cancels_instead_of_converting() {
        const event = drop(["file:///tmp/example.png"], "")
        event.y = picker.cy - picker.outerR - 20
        compare(picker.indexAt(event.x, event.y), -1)
        picker.handleDrop(event)
        compare(backend.calls, 0)
        verify(!event.accepted)
    }
    function test_edit_drop_uses_the_same_uri_fallback() {
        picker.open(["file:///tmp/example.png"], true)
        picker.handleDrop(drop([], "file:///tmp/example.png\n"))
        compare(backend.calls, 1)
        compare(backend.operation, "edit")
        compare(backend.chosen, "crop")
    }
    function test_more_does_not_launch_until_a_format_is_chosen() {
        picker.open(["file:///tmp/music.aac"], false)
        compare(picker.formats[5], "more")
        picker.pick(5, picker.files)
        compare(backend.calls, 0)
        compare(picker.formats[0], "opus")
        picker.pick(0, picker.files)
        compare(backend.calls, 1)
        compare(backend.chosen, "opus")
    }
    function test_finished_drag_does_not_close_more_choices() {
        picker.open(["file:///tmp/music.aac"], false)
        picker.pick(5, picker.files)
        picker.handleDragExit()
        wait(450)
        verify(picker.visible)
        verify(!picker.closing)
        compare(backend.calls, 0)
    }
    function test_literal_percent_in_filename_does_not_break_label() {
        picker.files = ["file:///tmp/100%.png"]
        compare(picker.fileLabel(), "100%.png")
        picker.files = ["file:///tmp/my%20file.png"]
        compare(picker.fileLabel(), "my file.png")
    }

    function test_zip_together_comes_first_for_several_files_and_zip_each_is_named_plainly() {
        const two = ["file:///tmp/a.txt", "file:///tmp/b.txt"]
        picker.open(two, false)
        compare(picker.formats[0], "zip-all")
        compare(picker.label("zip-all"), "Zip together")
        compare(picker.label("zip"), "ZIP each")
        // one file keeps the plain name
        picker.open(["file:///tmp/example.png"], false)
        compare(picker.label("zip"), "ZIP")
    }

    function test_picking_zip_together_sends_every_file_in_one_request() {
        const two = ["file:///tmp/a.txt", "file:///tmp/b.txt"]
        picker.open(two, false)
        picker.pick(0, picker.files)
        compare(backend.calls, 1)
        compare(backend.operation, "convert")
        compare(backend.chosen, "zip-all")
        compare(backend.chosenUrls.length, 2)
    }

    function test_arrow_tab_home_and_end_move_round_the_ring() {
        // example.png offers two slots in this test's backend
        compare(picker.formats.length, 2)
        compare(picker.hover, -1)
        picker.stepBy(1); compare(picker.hover, 0)
        picker.stepBy(1); compare(picker.hover, 1)
        picker.stepBy(1); compare(picker.hover, 0)      // wraps round
        picker.stepBy(-1); compare(picker.hover, 1)     // and back
        picker.jumpTo(false); compare(picker.hover, 0)
        picker.jumpTo(true); compare(picker.hover, 1)
    }

    function test_the_first_backward_step_starts_on_the_last_slot() {
        picker.stepBy(-1)
        compare(picker.hover, picker.formats.length - 1)
    }

    function test_keyboard_pick_launches_the_slot_you_are_on_once() {
        picker.stepBy(1)
        picker.pick(picker.hover, picker.files)
        compare(backend.calls, 1)
        compare(backend.chosen, "webp")
    }

    function test_make_smaller_asks_how_much_in_a_second_ring() {
        picker.open(["file:///tmp/photo.jpg"], false)
        compare(picker.formats[1], "smaller-image")
        picker.pick(1, picker.files)
        compare(backend.calls, 0)                       // nothing runs yet
        compare(picker.levelMode, true)
        compare(picker.formats.length, 3)
        compare(picker.label(picker.formats[0]), "Light")
        compare(picker.label(picker.formats[2]), "Strong")
        picker.pick(1, picker.files)
        compare(backend.calls, 1)
        compare(backend.operation, "convert")
        compare(backend.chosen, "smaller:medium")
        compare(backend.chosenUrls[0], "file:///tmp/photo.jpg")
    }

    function test_opening_the_wheel_again_leaves_the_level_ring() {
        picker.open(["file:///tmp/photo.jpg"], false)
        picker.pick(1, picker.files)
        compare(picker.levelMode, true)
        picker.open(["file:///tmp/photo.jpg"], false)
        compare(picker.levelMode, false)
        compare(picker.formats[1], "smaller-image")
    }

    function test_a_video_whose_codec_is_left_out_says_which_in_both_wheels() {
        picker.open(["file:///tmp/iphone-hevc.mov"], false)
        compare(picker.emptyHint(), "ArkaOS can't read HEVC (H.265): Fedora leaves it out for patent reasons")
        picker.open(["file:///tmp/iphone-hevc.mov"], true)
        verify(picker.emptyHint().indexOf("HEVC") >= 0)
    }

    function test_empty_ring_hint_explains_heic_and_stays_plain_otherwise() {
        picker.open(["file:///tmp/IMG_0001.HEIC"], false)
        compare(picker.formats.length, 0)
        verify(picker.emptyHint().indexOf("HEIC") >= 0)
        picker.open(["file:///tmp/notes.xyz"], false)
        compare(picker.emptyHint(), "This file can't be converted yet")
        picker.open(["file:///tmp/IMG_0001.heic"], true)
        compare(picker.emptyHint(), "Edits work on pictures, PDFs, sound, video and text files")
    }

    // "Smaller" on the edit wheel asks how much first, then converts (it is not an edit window).
    function test_edit_smaller_asks_the_level_then_converts() {
        picker.open(["file:///tmp/clip.mp4"], true)
        picker.pick(1, picker.files)
        compare(backend.calls, 0)
        compare(picker.levelMode, true)
        compare(picker.formats[0], "smaller:light")
        picker.pick(2, picker.files)
        compare(backend.calls, 1)
        compare(backend.operation, "convert")
        compare(backend.chosen, "smaller:strong")
    }
    function test_other_edit_tools_still_run_as_edits() {
        picker.open(["file:///tmp/clip.mp4"], true)
        picker.pick(2, picker.files)
        compare(backend.operation, "edit")
        compare(backend.chosen, "bleep")
    }
    function test_size_is_shown_for_the_files() {
        picker.open(["file:///tmp/clip.mp4"], true)
        compare(picker.sizeLabel, "1.2 MiB")
    }

    function test_size_targets_are_offered_only_when_the_file_is_bigger() {
        picker.open(["file:///tmp/clip.mp4"], true)
        picker.pick(1, picker.files)
        compare(picker.formats.length, 3)
        picker.open(["file:///tmp/big-clip.mp4"], true)
        picker.pick(1, picker.files)
        compare(picker.formats.indexOf("smaller:10mb") >= 0, true)
        compare(picker.label("smaller:25mb"), "Under 25 MB")
    }

    function test_the_middle_says_what_a_format_slot_does() {
        picker.open(["file:///tmp/clip.mp4"], false)        // the format wheel, not the edit wheel
        const i = picker.formats.findIndex(f => picker.targets.indexOf(f) >= 0)
        verify(i >= 0, "no format slot in " + picker.formats)
        picker.hover = i
        compare(picker.hubText(), "Make a " + picker.label(picker.formats[i]) + " copy")
        const more = picker.formats.indexOf("more")
        if (more >= 0) {
            picker.hover = more
            compare(picker.hubText(), "More choices")
        }
        picker.hover = -1
        compare(picker.hubText(), "Pick one")
    }

    function test_the_ring_keeps_clear_of_the_dock_at_the_bottom() {
        picker.open(["file:///tmp/photo.jpg"], false)
        picker.placed = false
        picker.place(picker.width / 2, picker.height - 2)       // a file right above the dock
        verify(picker.cy + picker.outerR <= picker.height - picker.dockClear,
               "ring bottom " + (picker.cy + picker.outerR) + " reaches the dock band below " + (picker.height - picker.dockClear))
        picker.placed = false
        picker.place(picker.width / 2, 2)                        // the top edge keeps its small margin
        compare(picker.cy, picker.outerR + 8)
    }

    // Motion: the ring opens from a small step and a reopen in mid-close never jumps back to the start.
    function test_opens_with_a_spring_not_a_jump() {
        compare(picker.shown, 0)
        tryVerify(function() { return picker.shown > 0.05 }, 2000)
        tryVerify(function() { return picker.shown === 1 }, 2000)
    }
    function test_reopen_in_mid_close_carries_on() {
        tryVerify(function() { return picker.shown === 1 }, 2000)
        picker.close()
        tryVerify(function() { return picker.shown < 0.7 && picker.shown > 0.05 }, 1000)
        const before = picker.shown
        picker.open(["file:///tmp/example.png"], false)
        verify(picker.visible)
        verify(Math.abs(picker.shown - before) < 0.001, "jumped from " + before + " to " + picker.shown)
        tryVerify(function() { return picker.shown === 1 }, 2000)
    }
    function test_close_hides_when_settled() {
        tryVerify(function() { return picker.shown === 1 }, 2000)
        picker.close()
        tryVerify(function() { return !picker.visible }, 2000)
        compare(picker.closing, false)
    }
}
