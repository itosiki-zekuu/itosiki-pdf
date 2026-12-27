"""Offline cases. Run python scripts/test_check_cla.py from a trusted checkout."""
from copy import deepcopy
import unittest
from check_cla import inspect, STATEMENT


class EvidenceTest(unittest.TestCase):
    def setUp(self):
        self.user = dict(id=22, login="tester", type="User")
        self.pr = dict(user=self.user, head=dict(sha="abc"), commits=1, body="",
                       created_at="2026-02-01", base=dict(sha="def", repo=dict(owner=dict(id=1))))
        self.rows = [dict(author=self.user, commit=dict(message="change"))]
        self.comment = dict(id=55, user=self.user, body=STATEMENT,
                            created_at="2026-02-02", updated_at="2026-02-02")
        self.comments = [self.comment]

    def get(self, path, pages=False):
        if "/commits?" in path:
            return self.rows
        if "/comments?" in path:
            return [] if self.pr["body"] and "/issues/2/" in path else self.comments
        if path.endswith("/1"):
            return dict(created_at="2026-01-01")
        return self.pr

    def check(self):
        return inspect("owner/repo", 2, self.get)["manual_flags"]

    def test_first(self):
        self.assertFalse(self.check())

    def test_repeat(self):
        self.pr["body"] = "CLA: #1\r\n"
        self.comment.update(created_at="2026-01-02", updated_at="2026-01-02")
        self.assertFalse(self.check())

    def test_late(self):
        self.pr["body"] = "CLA: #1"
        self.assertTrue(self.check())

    def test_invalid(self):
        for bad in [dict(user=dict(id=33, type="User")), dict(body="> " + STATEMENT),
                    dict(body=STATEMENT.replace("v1.0", "v0.9")), dict(updated_at="2026-02-03"),
                    dict(user=dict(id=22, type="Bot"))]:
            self.comments = [{**self.comment, **bad}]
            self.assertTrue(self.check())

    def test_authors(self):
        for author in [None, dict(id=33, login="another", type="User")]:
            self.rows[0]["author"] = author
            self.assertTrue(self.check())

    def test_coauthors(self):
        self.rows[0]["commit"]["message"] = "change\nCo-authored-by: person"
        self.assertTrue(self.check())

    def test_partial(self):
        self.pr["commits"] = 251
        self.assertTrue(self.check())

    def test_changed(self):
        def changed(path, pages=False):
            data = deepcopy(self.get(path, pages))
            self.pr["head"]["sha"] = "other"
            return data
        with self.assertRaises(ValueError):
            inspect("owner/repo", 2, changed)


if __name__ == "__main__":
    unittest.main()
