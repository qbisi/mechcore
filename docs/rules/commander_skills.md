# 指挥官技能冷却（Commander Skill Cooldowns）

标准 1v1 指挥官技能的两项回合制冷却存储在 [`catalogs/commander_skills.json`](../../catalogs/README.md)（`commander_skills.*.cooldown`）：`initial_cooldown` 对应 `initialCoolDown`，`cooldown` 对应 `releaseInterval`。

## 冷却计数规则

- **加入面板**：技能槽加入面板时以 `initial_cooldown` 计入初始冷却（大于 0 时，自加入回合起满该回合数后才解除）。
- **回合开始更新**：每回合开启时，上一回合消耗过的槽位重置为 `cooldown`；其余槽位冷却减 1（最低为 0）。部署类技能（如 Intensive Training、Redeploy）同样视为消耗槽位；`cooldown = 0` 的技能（如 Field Recovery、Mobile Beacon）可每回合释放。
- **回放快照时机**：回合快照采集于本回合冷却递减之前，因此快照记录的是上一回合末的冷却值，并将上一回合消耗的槽位标记为激活态。
- **施放校验差异**：指向单位或建筑施放时校验槽位不得处于激活或冷却态；指向区域施放时不走此槽位冷却检查。

## 锚点

- 冷却字段与初始冷却判断：`CommanderSkillData.initialCoolDown`、`CommanderSkillData.releaseInterval`、`CommanderSkillBase.IsInInitialCoolDown`
- 施放标记与合法性校验：`CommanderSkillManager.ReleaseCommanderSkill`、`PAP_ReleaseCommanderSkill.Check`、`CommanderSkillManager.CanReleaseCommanderSkill`

## 未确立

- `cooldown = -1`（如 Unit Recycle）的 getter 在构建中已内联，其精确行为未确立。
