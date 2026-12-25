#!/usr/bin/env python3
"""Find views of SwiftExampleApp with more than one item alert.

Of two `.alert(item:)` attached to the same view SwiftUI presents only the last
one, so a refusal shown through the first is never seen, and the compiler takes
it. A form that says more than one thing uses one `.formAlert` (`FormAlert`).
"""

from pathlib import Path
import unittest

APP = Path(__file__).resolve().parents[1] / "SwiftExampleApp/SwiftExampleApp"


def stacked_alerts(source):
    """The 1-based lines of an item alert that follows another in its chain.

    A chain is the run of lines at one indentation that start with a dot;
    closing brackets, comments and deeper lines belong to it.
    """
    alerts_in_chain = {}
    stacked = []
    for number, line in enumerate(source.splitlines(), start=1):
        text = line.lstrip(" ")
        if not text or text.startswith(("//", "#")):
            continue
        indent = len(line) - len(text)
        alerts_in_chain = {k: v for k, v in alerts_in_chain.items() if k <= indent}
        if text.startswith((".alert(item:", ".formAlert(")):
            alerts_in_chain[indent] = alerts_in_chain.get(indent, 0) + 1
            if alerts_in_chain[indent] > 1:
                stacked.append(number)
        elif not text.startswith((".", "}", ")")):
            alerts_in_chain.pop(indent, None)
    return stacked


class FormAlertUseTests(unittest.TestCase):
    def test_should_attach_at_most_one_item_alert_to_a_view(self):
        files = sorted(APP.rglob("*.swift"))
        self.assertGreater(len(files), 100, "the app's sources were not found")
        found = [
            f"{file.relative_to(APP)}:{line}"
            for file in files
            for line in stacked_alerts(file.read_text(encoding="utf-8"))
        ]
        self.assertEqual(found, [], "a second item alert on the same view")

    def test_should_tell_stacked_alerts_from_alerts_on_different_views(self):
        stacked = """\
Form {
}
.alert(item: $first) { _ in
    Alert(title: Text("a"))
}
.navigationTitle("b")
.alert(item: $second) { _ in
    Alert(title: Text("c"))
}
"""
        self.assertEqual(stacked_alerts(stacked), [7])
        mixed = stacked.replace(".alert(item: $second)", ".formAlert($second)")
        self.assertEqual(stacked_alerts(mixed), [7])
        apart = stacked.replace('.navigationTitle("b")', 'Text("b")')
        self.assertEqual(stacked_alerts(apart), [])


if __name__ == "__main__":
    unittest.main()
