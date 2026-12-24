"""Unit tests for `mct.decomp.rules_anchors` section and anchor parsing."""

from __future__ import annotations

from pathlib import Path
import tempfile
import unittest

from mct.decomp import rules_anchors


class RulesAnchorsParsingTest(unittest.TestCase):
    def test_parses_compact_chinese_anchor_section(self) -> None:
        doc = """\
# 示例规则

正文不解析 `IgnoredType.IgnoredMethod`。

## 锚点

- 核心更新：`FightingState.Update`、`FightCoreSystem.TeamUpdate`
  以及显式接口 `FightMech.GameRiver.Fight.IAttacker.IsAttackingEnergyShield`
- 嵌套类：`Outer.Inner.Run`

## 未确立

- 此处提及的 `Unresolved.SkipMe` 不纳入锚点。
"""
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "sample.md"
            path.write_text(doc, encoding="utf-8")
            items = rules_anchors.read_items(path)

        self.assertEqual(len(items), 2)
        self.assertEqual(
            items[0][1],
            [
                ("FightingState", "Update"),
                ("FightCoreSystem", "TeamUpdate"),
                ("FightMech.GameRiver.Fight.IAttacker", "IsAttackingEnergyShield"),
            ],
        )
        self.assertEqual(items[1][1], [("Outer.Inner", "Run")])

    def test_parses_legacy_evidence_read_section(self) -> None:
        doc = """\
# Legacy rule

## Evidence

### Recorded

- Ignored recording mention `Foo.Bar`.

### Read

- Claim one: `FightSkill.SearchAttackTarget`,
  `SkillAttackableChecker.Check`.

### Not established

- Ignored unresolved `Baz.Qux`.
"""
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "legacy.md"
            path.write_text(doc, encoding="utf-8")
            items = rules_anchors.read_items(path)

        self.assertEqual(len(items), 1)
        self.assertEqual(
            items[0][1],
            [
                ("FightSkill", "SearchAttackTarget"),
                ("SkillAttackableChecker", "Check"),
            ],
        )


if __name__ == "__main__":
    unittest.main()
