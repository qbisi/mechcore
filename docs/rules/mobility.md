# 部署机动性（Deployment Mobility）

本规则定义部署阶段哪些编队允许执行 [`move_unit`](../spec/document/action.md#move_unit)，以及何种机制会解除留存编队的移动限制。

## 规则

- 编队仅在**到达当回合**可自由移动（包括商店购买、增援卡发放、开局部队与回合初军官发放）；进入后续回合后即锁定在原位，除非被以下三类机制之一解锁：

| 来源 | ID | 解锁范围 |
| --- | --- | --- |
| Deployment Module | 装备 `13040001` | 佩戴该装备的编队（每回合） |
| Jump Drive | 科技 `1606` Wasp / `1611` Overlord / `1616` Phoenix | 对应单位类型的全部编队（每回合） |
| Redeploy | 指挥官技能 `1000001` | 被指定的单个编队（仅本回合剩余部署期；槽位记为 `used`） |

- `TerritoryManager.CanMoveUnits` 对每支编队只做一次判断：`CardElement.CanMovable()`，即 `mobilityState != Limit`（`MobilityState` 取值为 `Once`、`Limit`、`Free`）。
- 施放 Redeploy 时 `ChangeMobilityState` 向目标写入 `Once` 并保存旧状态，撤销时经 `UndoChangeMobilityState` 恢复。
- 回合初由军官发放的编队在回放快照中的 `roundCount` 可能已读作 `1`，需以“不小于上一回合结束时的单位分配器编号”识别其为本回合到达。

## 锚点

- 移动许可判定与 Redeploy 状态切换：`TerritoryManager.CanMoveUnits`、`CardElement.CanMovable`、`PAP_ReleaseCommanderSkill.ChangeMobilityState`、`PAP_ReleaseCommanderSkill.UndoChangeMobilityState`

## 未确立

- 回合初写入 `Limit` 与装备/科技写入 `Free` 的调用点在构建中已内联（无 `CardElement.SetMobilityState` 显式调用点），未逐一追查反编译指令。
- 回放语料不含被游戏拒绝的非法移动，因此无法仅靠语料排除游戏存在更严格隐藏条件的可能。
