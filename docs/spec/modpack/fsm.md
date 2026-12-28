# 声明式战斗行为扩展规范

## 范围

本契约界定 [`ModPack` v2](pack.md) 中声明式战斗行为扩展的边界与准入原则，说明为何 `ModPack` v2 不再接受旧版基于商业游戏状态类映射的 `behaviors_v2` 模板目录（`rules/behaviors/`）与单位内联 `behaviors[]` 字段，并明确核心包与仿真内核的行为扩展约束。

与相邻契约的职责边界：

- [`pack.md`](pack.md)：定义 `ModPack` v2 目录树、`capabilities` 校验（仅接受 `builtin_v2`）、叠层合并与内容指纹；
- [`unit.md`](unit.md)：定义单位底盘、技能槽位与 `technologies` 声明；
- [`skills.md`](skills.md)：定义内联 `SkillSpec` 管线与统一 `Effect[]` 原语；
- [`architecture.md`](../simulation/architecture.md)：定义战斗主循环阶段顺序、旁路状态表（side-table）原则与确定性不变量。

---

## 完整字段形态

`ModPack` v2 在 `pack.json`、`rules/` 目录与单位文件中**不声明**任何外部或内联状态机文件：

- `pack.json` 的 `capabilities` 字段仅允许 `"builtin_v2"`；声明 `"behaviors_v2"` 或任意未注册能力名时，加载器与校验脚本一律 fail-closed 拒绝；
- `rules/behaviors/` 目录与 `rules/entities/units/<unit>.json` 中的 `behaviors` 字段均不属于合法 `ModPack` v2 Schema，出现即被严格反序列化（`deny_unknown_fields`）拒绝；
- `mechcore-document::behaviors` 保留空占位注册表类型（`BehaviorSet`、`CompiledBehaviorSet`），向引擎门面与时间轴提供稳定的零开销查询接口（空状态机列表与无永久抢占覆写）。

---

## 规范形式

- 规则包中所有非静态属性或阶段性战斗机制，须通过正交的、语义清晰的声明式原语直接建模于 [`skills.md`](skills.md) 或后续洁净室反应式子系统契约中；
- 任何新增的声明式行为扩展须同时满足：全十进制量纲、零数字实体 ID、显式命名空间与确定性步序绑定，并配套完整的核心包参考用例（`packs/reference/`）与仿真单元测试。

---

## 排除字段

- **`rules/behaviors/*.json` 与单位私有 `behaviors[]`**：禁止旧版 `behaviors_v2` 状态机模板文件、寄存器表达式（`var:*` / `param:*` / `q32:*`）及按内部类名切分的绑定模式；
- **非封闭脚本与运行时状态**：不接受任意脚本语言、自由路径反射或单场战斗运行时寄存器快照。

---

## 待决问题

1. **洁净室反应式机制建模形态**：后续引入条件触发、形态切换与受击反应等高阶战斗机制时，应以正交的声明式效果原语（扩展 `Effect`）建模，抑或引入基于确定性事件钩子的轻量级反应式规则表？
