import unittest

from lock_changes import summary


def lock(*entries):
    root = '[[package]]\nname="pez"\nversion="0.6.0"\ndependencies=["direct 1.0.0"]\n'
    return root + "".join(
        f'[[package]]\nname="{name}"\nversion="{version}"\nsource="registry+private"\n'
        for name, version in entries
    )


class LockChanges(unittest.TestCase):
    def test_compares_all_versions_and_hides_sources(self):
        old = lock(("direct", "1.0.0"), ("child", "1.0.0"), ("old", "0.1.0"))
        new = lock(("direct", "1.1.0"), ("child", "2.0.0"), ("child", "1.0.0"), ("new", "1.0.0-rc.1"))
        result = summary(old, new)
        self.assertIn("`direct` | Direct | `1.0.0` | `1.1.0` | Changed", result)
        self.assertIn("`child` | Transitive | `1.0.0` | `1.0.0`, `2.0.0` | Changed (new duplicate)", result)
        self.assertIn("`old` | Transitive | `0.1.0` | — | Removed", result)
        self.assertIn("`new` | Transitive | — | `1.0.0-rc.1` | Added", result)
        self.assertNotIn("private", result)
        self.assertIn("duplicate resolved", summary(new, old))

    def test_order_does_not_matter(self):
        a, b = ("dep", "0.1.0"), ("dep", "0.2.0")
        self.assertIn("No external package version changes", summary(lock(a, b), lock(b, a)))

    def test_rejects_markdown_in_untrusted_fields(self):
        for record in [("` | fake", "1.0.0"), ("ok", "1.0.0<img>")]:
            with self.assertRaises(ValueError):
                summary(lock(), lock(record))
