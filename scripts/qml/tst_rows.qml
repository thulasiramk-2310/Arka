import QtQuick
import QtTest
import "../../plasma-statuspill/contents/ui/Rows.js" as Rows

// The status pill's row states and the one wording for a setting that is not in place.
TestCase {
    name: "Rows"

    function test_one_vocabulary() {
        compare(Rows.stateOf("bool", false), "Needs attention")
        compare(Rows.stateOf("sandbox", "None"), "Needs attention")
        compare(Rows.stateOf("bool", true), "Configured")
        compare(Rows.stateOf("bool", undefined), "Unavailable")
    }
    function all(s) { return Rows.ROWS.map(function () { return s }) }
    function test_single_out_is_named() {
        var st = all(Rows.CONFIGURED)
        st[5] = Rows.NOT_SET
        compare(Rows.singleOut(st), "Firewall")
    }
    function test_nothing_out_or_two_out_names_nothing() {
        compare(Rows.singleOut(all(Rows.CONFIGURED)), "")
        var st = all(Rows.CONFIGURED)
        st[5] = Rows.NOT_SET
        st[1] = Rows.NOT_SET
        compare(Rows.singleOut(st), "")
    }
    function test_dns_needing_attention_alone_is_named_without_claiming_it_is_off() {
        var vals = ["Plaintext", "Degraded", "ForcedPlaintext", "PausedForSignIn", "ServerUnreachable"]
        for (var i = 0; i < vals.length; i++) {
            var st = all(Rows.CONFIGURED)
            st[0] = Rows.stateOf("dns", vals[i])
            compare(st[0], "Needs attention", vals[i])
            compare(Rows.singleOut(st), "Encrypted DNS (DoT)", vals[i])
        }
        // ArkaOS counts Offline as needing attention too; the pill shows its own lookup-failed text first.
        compare(Rows.stateOf("dns", "Offline"), "Needs attention")
    }
    function test_unclear_or_stale_is_not_named() {
        var st = all(Rows.CONFIGURED)
        st[5] = Rows.UNAVAILABLE
        compare(Rows.singleOut(st), "")
        st[5] = "Not recently checked"
        compare(Rows.singleOut(st), "")
    }
}
