"""Unit tests for `mct.check.skills`."""

from __future__ import annotations

from pathlib import Path
import tempfile
import unittest

from mct.check import skills


class SkillsCheckTest(unittest.TestCase):
    def test_real_mechcore_tools_skills_pass(self) -> None:
        count, problems = skills.check_skills()
        self.assertEqual(count, 5)
        self.assertEqual(problems, [])

    def test_detects_broken_links_anchors_frontmatter_and_unknown_commands(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            skill_dir = root / "skills" / "broken"
            skill_dir.mkdir(parents=True)
            (root / "docs").mkdir()
            (root / "docs" / "real.md").write_text("# Real Doc\n\n## Valid Heading\n", encoding="utf-8")

            (skill_dir / "SKILL.md").write_text(
                """\
---
name: broken
---

See [missing](../../docs/missing.md) and [bad anchor](../../docs/real.md#nope).

Run `mct decomp nonexistent` and `mechcore-tools fixtures bogus`.

```sh
uv run --project mechcore-tools mct bogus-group sub
mechcore-tools game bogus-verb
mechcore-tools game tournament bogus-action
tools=mechcore-tools/target/release/mechcore-tools
"$tools" unknown-top
```
""",
                encoding="utf-8",
            )

            count, problems = skills.check_skills(root / "skills")
            self.assertEqual(count, 1)
            joined = "\n".join(problems)
            self.assertIn("frontmatter missing `description`", joined)
            self.assertIn("broken relative link ../../docs/missing.md", joined)
            self.assertIn("no heading for #nope", joined)
            self.assertIn("unknown mct subcommand `mct decomp nonexistent`", joined)
            self.assertIn("unknown mechcore-tools subcommand `mechcore-tools fixtures bogus`", joined)
            self.assertIn("unknown mct command group 'bogus-group'", joined)
            self.assertIn("unknown mechcore-tools subcommand `mechcore-tools game bogus-verb`", joined)
            self.assertIn("unknown mechcore-tools subcommand `mechcore-tools game tournament bogus-action`", joined)
            self.assertIn("unknown mechcore-tools subcommand `mechcore-tools unknown-top`", joined)


if __name__ == "__main__":
    unittest.main()
