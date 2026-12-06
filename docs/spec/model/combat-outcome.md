# 战果预测模型规范（Combat Outcome Model）

## 范围

本规范定义单回合战果预测与共享战斗物理骨干模型（Combat Outcome Model）的整体契约，涵盖：

- 模型在 Bot 搜索与后续策略/价值网络体系中的架构定位与随机性处理边界；
- 严格脱离 `mechcore` 二进制的三层模型设计：**第一层数据预处理**、**第二层实体编码与 Transformer 骨干**、**第三层两态互斥门控、条件低秩存活协方差与无参物理组合**；
- 仅消费 [`catalog.json`](../mechcore/rpc.md#catalog请求) 与 [`expanded fight`](../document/fight.md) 的损失函数、分层评测指标、模型落盘结构与 ONNX 推理导出契约。

与兄弟契约的分工：

- [`../dataset/combat-outcome.md`](../dataset/combat-outcome.md)：定义跨版本单边资产池、防泄漏切分、交叉配对、5 类程序化主题变异与 `JSONL.zst` 数据落盘契约；
- [`../document/fight.md`](../document/fight.md) 与 [`../document/layout.md`](../document/layout.md)：定义 `expanded` 展开形态的输入 `sub_effects` 与展开 `outcome`；
- [`../mechcore/rpc.md`](../mechcore/rpc.md#catalog请求)：定义模型编码期唯一静态真源 `catalog.json`；
- [`../mechcore/solve.md`](../mechcore/solve.md)：定义下游 Bot 在线求解协议。

明确边界：

- **输入严格闭合于核心战斗物理事实**：不接受跨回合经济与部署字段（`reactor_core`、`supply`、`shop`、`unlocked_units`、`reinforce_*`、`cooldown`、`units[].value`、`movable`、`exp_ratio`），不接受 `seed`、`random_state`、`next_index`，亦剔除对站位物理或战果归因无独立影响（或微扰极弱、归入未建模微随机边界）的 `map_id`、`round`、`source`、`recordPosition`、`recordRotated`（沙漠地图 `1001/1031/1032` 蓝方底边外及底缘极少数中立水晶的微弱避障/碾压扰动同 `seed` 一并边缘化）；v1 不预测单位经验增量 `exp_gain`；
- **纯离线零引擎依赖**：训练与推理预处理只依赖 `catalog.json` 与展开态布局/战斗 JSON，不调用 `mechcore` 二进制，不依赖 `preview` 预搜索输出；
- **仅使用 Level 0 展开战果监督**：不引入需读取 MCFR 逐帧/事件表的监督信号（不包含 `rebirth_gaps` 分段积分、跨阵营伤害流向边 `W_{j -> i}` 或开战首帧索敌图监督）。

---

## 定位与随机性边界

### 1. 双重定位

1. **单回合快速评分器（Fast Surrogate）**：在 Bot 搜招阶段以毫秒级批量前向评估大候选集，在精确模拟器终审前完成高相关性初筛；
2. **共享战斗物理骨干（Shared Combat Backbone）**：通过密集的实体级存活、死亡时刻、残血与导弹命中监督，学习兵种克制、射程先手、站位纵深、EMP 科技失效与打击技能致死物理；其输出表征可直接迁移至后续接入跨回合经济上下文（`L2 State Context Encoder`）的策略头 $\pi(a \mid S)$ 与整局价值头 $V(S)$。

### 2. 随机性处理边界

- **宏观可确定落点（直接作为确定输入）**：`orbital_bombardment` 与 `lightning_storm` 的子打击落点由团队流 `(round + team) * 4444` 决定，与 `system_seed` 独立；模型不预测随机技能落点，而是直接消费展开态给出的确定 `sub_effects`；
- **战内微观随机性与未建模微扰（边缘化为期望与相关性方差）**：尽管 `system_seed` 在对局协议中可见，但神经网络不拟合 PRNG 从整数种子到战内微随机序列（站位 jitter、攻击间隔抖动、空投散布、投射物散射）的映射，也不追求在已知单布局下还原精确尾部概率分布；模型对外提供对微观随机性与未建模细节边缘化后的**稳健期望战果、互斥开关与胜负概率、赢/输条件核伤量级，以及由单位级条件存活低秩协方差无参组合而成的因果相关核伤方差**，而真实对局中的对手动作不确定性与残局精确斩杀验证交由外层对手动作矩阵搜索及 Top-K 精确模拟器终审处理。

---

## 第一层：数据预处理

所有空间、时间与属性修饰的确定性变换均在进入神经网络前由数据预处理阶段完成，保证训练（DataLoader）与在线推理使用单一真源实现：

### 1. 空间坐标系规范化与 4× 近似对称增广

- **单边局部坐标系**：全盘所有空间实体统一变换至**当前评估方（己方）局部坐标系**（全图 $x \in [-360, 360]$、$y \in [-310, 310]$，`+y` 指向对手、`+x` 指向己方右侧）；
- **世界跨度折算**：实体 `rotated` 标记按所在区域侧翼异或规则（`rotated ^ is_flank`，见 [`layout.md`](../document/layout.md#区域感知旋转碰撞空间与网格对齐)）折算为实际世界占位宽深 `(w, d)`；
- **移动信标编队覆盖率**：对己方 `mobile_beacon` / `mobile_beacon_card`（起始作用圆半径 `40m`，见 `catalog.battle_skills.mobile_beacon.radius`），预处理依据 `catalog.units.<name>` 的 `footprint: {width, depth}`、`slot_size`、`members` 与 `collision_radius` 重建编队成员名义格点坐标：先按未旋转占位计算 `max_cols = width // slot_size`、`rows = ceil(members / max_cols)`，若 `rotated == true` 则交换 `(width, depth)` 与 `(rows, max_cols)`（即 `(width, depth, rows, max_cols) = (depth, width, max_cols, rows)`），取 `row_step = depth // rows`、`col_step = width // max_cols` 计算各成员相对于编队中心（朝向 `+y`）的局部槽位中心 `(local_x, local_y)`，再按所在区域朝向旋转至己方局部坐标（主区 `0°` 取 `(local_x, local_y)`，左侧翼 `x < -300` 朝向 `+x` 取 `(local_y, -local_x)`，右侧翼 `x > 300` 朝向 `-x` 取 `(-local_y, local_x)`）；逐成员判定其碰撞圆是否落入己方**首个**满足 `dist(slot_center, p1) <= 40 + collision_radius` 的移动信标首点 `p1` 作用范围内（边缘化处理亚米级随机微抖动），直接计算出受影响成员比例 `beacon_coverage ∈ [0, 1]`（单成员或全体命中时为 `1.0`，部分命中为实际比例 `k / members`，无信标或未命中为 `0.0`）；
- **4× 近似对称增广**：不输入 `map_id`，训练期在 DataLoader 中执行水平镜像（$x \to -x$）与红蓝视角互换（$180^\circ$ 旋转 $(x, y) \to (-x, -y)$ 并同步互换阵营标记与战果标签）。镜像与旋转**必须直接同步变换已展开的 `sub_effects` 坐标与信标路径点**，绝不重新调用引擎展开。沙漠地图（`1001/1031/1032`）蓝方底边外及 `y = -310` 底缘仅极少数高优先级中立水晶带来的轻微非对称避障扰动，按未建模微观微扰边缘化处理，以保留完整 4× 增广的数据红利。

### 2. 时间归并与缩放变换

- **侧翼部署准备时间折叠**：`travelling` 标记与 `super_deployment_time_rate` 修饰在预处理期合并为单一标量 **`flank_deploy_delay`**，在标准规则下仅取三个离散物理时长：**`0s`**（非侧翼传送中 / 主区单位）、**`8s`**（`travelling == true` 且无快速传送军官）与 **`4s`**（`travelling == true` 且携带 `-0.5` 减时军官 `quick_teleport`，由 `8 × (1 - 0.5) = 4s` 算得）；
- **空投入场延迟**：空投召唤 `support_skills` 与新释放 `shield_airdrop` 按 `catalog.battle_skills.<name>` 提取确定性入场时间 `entry_delay`（其余为 `0`）；
- **破塔瘫痪时间映射**：依据双方 `tower_strengthen_levels` 直接查 `catalog.tower.levels[level]`，同时提取每座塔的最大生命 `max_life` 与倒塌后全军瘫痪时长 **`destroyed_buff_duration`**（级别 `0..4` 对应 `9s / 7s / 5s / 3s / 1s`）；
- **绝对存活/死亡时刻时间压缩**：所有真实退场/摧毁帧 $t$（单位与召唤物的 `death_ticks`、`rebirth_death_ticks`、`reborn_death_ticks`，建筑/拦截器/护盾的 `destroyed_tick`，以及战斗总帧数 $T_{\text{end}}$）均先逐事件按绝对战斗帧单调压缩至 `[0, 1)`，存活至战终的质量视为 $t = \infty \implies g(\infty) = 1$：
  $$g(t) = 1 - e^{-t / \tau_0}$$

### 3. 属性修饰计算规则与常态 / EMP 双有效面板预计算

依据 [`equipment_effects.md`](../../rules/equipment_effects.md) 与模拟器 [`data.rs`](../../../crates/simulation/src/data.rs) 规则，所有数值属性修饰统一按**固定值线性加减、正增益线性叠加、负减益乘法叠加**计算（正倍率在不同修饰来源间同样先合并求和）：

$$\text{effective} = \left(\text{base} + \sum \text{value}\right) \times \left(1 + \sum_{r > 0} r\right) \times \prod_{r < 0} (1 + r)$$

其中平值增减 `value` 直接与基础面板相加；全部正倍率 `r > 0`（属性增益）跨来源合并求算术和并作 `(1 + Σ r)`；全部负倍率 `r < 0`（属性减益）逐条累乘 `(1 + r)`（等价于 `Π (1 − |impair|)`）。为消除模型在“基础面板 + 原始增量”间重新拟合乘法/叠加公式的负担，预处理直接用上述精确公式为每个 `Unit Token` 预先算出**两套同量纲的最终有效属性面板**：

- **常态有效面板（EMP 未生效）**：合并作用于该单位的全部修饰来源——命中的 `officers`、`blueprints`、`energy_tower_skills`（三者在 `catalog.json` 中严格共享 `{stat_modifiers, targets}` 结构，按 `targets` 匹配）、穿戴 `equipments[].stat_modifiers`，以及全部已激活单位科技的静态 `stat_modifiers` / 按当前 `level` 查表的 `stat_modifiers_by_level`；
- **EMP 受压有效面板（仅长效修饰生效）**：剥离所有未标记 `ignores_emp: true` 的单位科技修饰，仅保留不受电磁脉冲失效影响的持久来源（`officers`、`blueprints`、`energy_tower_skills`、`equipments` 以及标记 `ignores_emp: true` 的单位科技，如 `centurion.dual_wield` 的 `-25.0` 射程修正）；无受 EMP 影响科技时两套面板一致。
- **非单位实体修饰作用域边界**：含 `targets.kind == every` 在内的全部 `officers` / `blueprints` / `energy_tower_skills` **仅匹配 `Unit`（含空投召唤与虚拟产兵子单位），不作用于塔、城墙、炮台与拦截器**；全游戏作用于非单位实体的军官修饰仅 3 项：`energy_shield_rate` 仅作用于 `contraption shield`（不含 `shield_airdrop`）、`missile_damage_rate` 仅作用于 `contraption missile`（不含战场技能）、`super_deployment_time_rate` 已折叠入 `flank_deploy_delay`。

---

## 第二层：实体编码与骨干架构

### 1. 全局汇聚 Token（`[CLS]`）

- 移除 `map_id`、`round` 与阵营级原始修饰词表；
- 仅保留 **1 个可学习的 `[CLS]` 全局汇聚 Token**，通过自注意力汇聚全场物理态势，供剧本全局头读取。

### 2. 单位双有效面板、特殊机制词条与虚拟产兵展开

针对 `Unit Token` 采用**预计算常态/EMP 双有效属性面板、特殊机制词条与选择性 ID Embedding（带 ID Dropout）、虚拟产兵子单位展开**三部分正交表示：

1. **常态 / EMP 双有效属性面板**：替代旧“基础面板 + 通道 A + 通道 B”三份拼接，两套同量纲有效面板分别对常态与 EMP 受压两种状态按游戏精确公式算出最终物理数值，每套包含：
   - 生命与输出：`log1p(eff_total_max_hp)`、`log1p(eff_damage)`、按目标域拆分的对地/对空有效伤害（`log1p(eff_ground_damage)`、`log1p(eff_air_damage)`）、`eff_interval`；
   - 射程与攻击权限：对地/对空有效射程（`eff_ground_range`、`eff_air_range`）、`eff_min_range`、`eff_splash_radius`、`eff_move_speed`、**有效对地/对空攻击权限**（`eff_can_hit_ground`、`eff_can_hit_air`，完整反映 `air_attack_toggle` 等生效态）、对空/对地索敌偏置（`eff_air_target_score_offset`、`eff_ground_target_score_offset`）；
   - 防御减伤与抛射物：`eff_damage_reduce_rate_base`、`eff_remote_damage_reduce_rate`、`eff_reduce_damage_value`；单轮抛射物数 `eff_projectile_count`、抛射物飞行速度 `eff_projectile_speed`，以及**当 `interceptible == true` 时的有效抛射物生命 `log1p(eff_projectile_max_life)`**（预处理直接用科技与装备叠加后的 `projectile_life_rate` 算好，`interceptible == false` 填 `0`）；
   - **单位自带区域护盾（Barrier）数值**：按单位等级查 `catalog` 计算区域大盾能量与半径——`log1p(eff_barrier_energy)` 与 `eff_barrier_radius / 100`（`fortress.barrier` / `hacker.barrier` 科技版随等级缩放，EMP 受压面板置 `0`；装备 `barrier` 抗 EMP 则双面板均为满值；无 Barrier 单位填 `0`）。
2. **特殊机制词条与选择性 ID Embedding（防过拟合）**：
   - 提取已激活科技与装备的 `mechanics[].tag`（如 `melee_mode`、`extra_weapon`、`energy_shield`、`barrier`、`rebirth`、`burrow`、`stealth`、`lifesteal`、`intercept_missile`、`reactive_armor` 等），**显式按 `ignores_emp` 分轨**；
   - **仅对含非数值隐藏机制的科技与装备在骨干输入端保留 ID Embedding，并在训练期对其施加 ID Dropout**（例如按预设概率整条置零），迫使网络优先通过双有效面板与 `mechanics[].tag` 泛化；
   - **纯数值科技/装备**（`mechanics` 为空，如全部 `elite_marksman`、`wasp.ground_specialization` 等）以及**全部效果已由双有效面板与有效权限无损表达的科技**（`target_domain_bias` 对空/对地专精、`air_attack_toggle` 对空开关）**不在战果骨干输入端挂科技/装备 ID Embedding**，防止反事实评估依赖 ID 记忆捷径；下游策略头 $\pi(a \mid S)$ 对未激活候选科技打分以及价值头 $V(S)$ 编码跨回合科技树经济态，在**战果骨干网之后**独立编码科技 ID。
3. **产兵单位虚拟子单位展开（`input-only`，复用 `Unit Token`）**：取消原“在母体 Token 内二次嵌入子单位科技表”的复杂分支；凡母体单位激活具备生产能力的科技或穿戴生产装备（`mechanics[].tag ∈ {summon_production, summon_on_death}`，含战工厂多产线与装备产线），均直接在母体位置展开为 **每条产线 1 个虚拟产兵 `Unit Token`**（标记 `is_produced = 1`、**不挂任何输出头**，与放弃 `dynamic_score` 监督严格一致）：
   - **完全复用标准 `Unit Token` 编码器**：依据产线的 `unit`、`parent_level`（`true` 取母体等级、`false` 取 `1`）、 teams/officers/blueprints/子单位自身已激活科技以及 `spawn_stat_modifiers`（如 `vortex.electromagnetic_twin`），直接通过同一预处理算出该子单位的常态/EMP 双有效面板、机械词条与选择性 ID Embedding（天然覆盖子单位全部加成）；
   - **产兵来源标量**：在 `Unit Token` 上附加轻量来源标量（`is_produced`、触发模式 `periodic / on_death / on_surface`、`spawn_interval`、`per_batch / max_batch`、`parent_emp_vulnerable`，非产兵单位填 `0`），并通过 Pairwise 边 `parent_of` 关联回母体。

### 3. 四类空间实体 Token 编码

全部 4 类空间实体共用统一几何基础字段：`side`（`own` / `opp`）、`token_type`（4 类）、归一化局部中心 `(x / 360, y / 310)`、有效世界占地 `(w / 100, d / 100)`。初始版本不计算手工启发式“初始技能暴露先验”，仅提供客观物理属性与几何位置：

#### 1. `Unit Token`（初始 `units` + 5 种空投召唤 `support_skills` + 虚拟产兵子单位 `input-only`）

- **身份、部署与产兵来源**：`unit_id` 嵌入、`level / 9`、`flank_deploy_delay`（`0s / 4s / 8s` 折叠值）、`entry_delay`、`has_drop_crush`、产兵来源标量（`is_produced`、触发模式、`spawn_interval`、`per_batch / max_batch`、`parent_emp_vulnerable`，踢除 `source`、`recordPosition`、`recordRotated`、`exp_ratio`、`spawn_duration`、`spawn_radius`）；
- **静态结构与武器拓扑（来自 `catalog.units.<name>`）**：
  - 编队体量与属性：`collision_radius`、`log1p(members)`、`size_class`、`domain`、`melee`（省略与 `melee` 高度重合的 `crosses_shields`）；
  - 攻击拓扑：主武器类型 `attack.path.type`（6 类主武器枚举：`projectile`、`direct`、`laser`、`sweep`、`control_beam`、`suicide`）、可被反导拦截标记 `attack.path.interceptible`、武器模式 `attack.weapons.mode`（`normal` / `group` / `standalone`）、单成员武器总数 `attack.weapons.weapon_count`、单组技能包含武器数 `attack.weapons.per_skill` 以及武器分组数 `weapon_count / per_skill`；
- **常态 / EMP 双有效面板、特殊机制词条与选择性 ID Embedding**：见上节预计算双有效面板与 `mechanics[].tag` / ID Dropout 规范；
- **移动信标注入**：`beacon_coverage ∈ [0, 1]`（编队成员受移动信标覆盖比例）及信标相对路径 `(p1 - pos, p2 - pos)`（`beacon_coverage == 0` 时路径填 `0`）。

#### 2. `Structure Token`（固定 4 座塔 + `constructions`）

- 类型嵌入（`energy_tower`、`research_center`、`defensive_wall`、`anti_armor_turret`、`rapid_fire_turret`）；
- `log1p(max_hp)`（双塔按 `tower_strengthen_levels` 查 `catalog.tower.levels[level].max_life`）、节数 `count`（城墙 `5`，其余 `1`）；
- **破塔瘫痪时长 `destroyed_buff_duration`**（双塔查 `catalog.tower.levels[level].destroyed_buff_duration`，非塔建筑填 `0`）；
- 炮台基础武器面板与攻击类型/武器分组描述（塔与城墙填 `0`）。

#### 3. `Device / Shield Token`（`shield`、`interceptor`、`shield_airdrop`）

- 类型嵌入（区分 `shield`、`interceptor`、`shield_airdrop_standing`、`shield_airdrop_release`）；
- `log1p(eff_max_energy_or_hp)`（`contraption shield` 叠加 `energy_shield_rate`；`shield_airdrop` 与 `interceptor` 不受军官影响）、作用半径 `radius`、`entry_delay`（新释放空投盾约 `1.0s`，其余 `0`）。

#### 4. `Macro-Skill Token`（`missile` + 打击/Buff/地形 `battle_skills`，含滞留油田）

- 技能类型嵌入（`missile` 及非召唤/非护盾/非信标的各类战场技能）；
- **统一几何子元 PointNet 池化**：
  - 随机圆技能（`orbital_bombardment`、`lightning_storm`）直接读取 `expanded` 的 `sub_effects`（`{tick, position, radius}`）；
  - 静态单圆、线型及滞留 `sticky_oil_bomb` 由离线编码器依据 `catalog.json` 静态几何/时间表/`grid_template` 与 `positions` / `grid_rows` 还原为统一子圆集合；`missile` 表示为单触发圆 `(pos, trigger_radius)`；
  - 每个子圆以相对该 Token 质心的 5 维向量 `(dx / 100, dy / 100, radius / 50, tick / 100, coverage)` 经共享轻量 MLP 做 `mean + max` 池化写入该 Token；
- **分项伤害与效果标量**：
  - **对单位单发伤 `log1p(sub_effect_damage)`**（电磁类技能为 `0`；仅 `contraption missile` 装置受 `missile_damage_rate` 加成，战场导弹技能不受军官影响）；
  - **对护盾专项伤 `log1p(energy_shield_damage)`**（电磁脉冲等破盾技能为 `20000`，其余未配置填 `0`）；
  - 若为 `missile` 装置（`interceptible == true`），同步记录 `log1p(catalog.contraptions.missile.max_life)` 与飞行速度 `speed`（非拦截实体填 `0`）；
  - 子圆总数 `log1p(n_sub)`、`crosses_shields`（能否直接穿透能量护盾）、EMP 禁用标记 / 减速 / 易伤 / 燃烧 / 烟雾 / 持续时间标量。

### 4. 实体对 2D 相对几何边偏置（Pairwise Attention Bias）

对任意一对空间实体 $(i, j)$（`[CLS]` 边全 `0`），构建静态成对特征并投影到各注意力头作为加性偏置（不写死移动轨迹预判，运动交互交由骨干 Self-Attention 自行学习）：

- 4 类阵营关系 one-hot（`own -> own`、`opp -> opp`、`own -> opp`、`opp -> own`）+ 1 位产兵关联标记 **`parent_of(i, j)`**（标记母体单位与自身虚拟产兵 `Unit Token` 的从属边）；
- 质心相对位移 `(dx / 360, dy / 310)`、质心欧氏距离 `d / 400` 与 **8 组多尺度高斯 RBF 距离基**（覆盖贴身、溅射、导弹触发、典型中远程射程门槛）；
- `x` 轴足迹投影是否重叠（同路对冲标记）；
- **域感知生效射程与盲区余量**（均取用 $i$ 的常态有效面板；无攻击能力或不能攻击对方时对应余量填 `0`）：
  - **有效攻防合法性 `eff_can_hit(i -> j)`**：结合常态有效对空/对地攻击权限（含 `air_attack_toggle` 等生效态）与 $j$ 的目标域判定；
  - **最大射程余量**：按 $j$ 所在域分别取常态有效对空或对地射程 `eff_range(i -> j)`（`eff_air_range_i` 或 `eff_ground_range_i`），计算 `clip((eff_range(i -> j) - d) / 100, -2, 2)`；
  - **最小射程死区余量**：纳入常态有效 `eff_min_range_i`，计算 `clip((d - eff_min_range_i) / 100, -2, 2)`（无最小射程限制或无攻击能力时填 `0`）；
- **矩形占位外边界对护盾 / 技能子圆的净空距离**：取实体 $i$ 以当前位置为中心、有效世界占位 `(w_i, d_i)` 的轴对齐矩形 $[x_i - w_i/2, x_i + w_i/2] \times [y_i - d_i/2, y_i + d_i/2]$ 到圆心 $p_c$ 的最短欧氏距离 $\text{dist\_rect}(i, p_c)$（同时精确适配横摆与旋转/侧翼竖摆编队，其余实体填 `0`）：
  - 当 $j$ 为独立 `Shield Token` 或携带 `barrier` 的 `Unit Token` 时，注入 `clip((r_shield_j - dist_rect(i, pos_j)) / 100, -2, 2)`；
  - 当 $j$ 为 `Macro-Skill Token`（含 `missile`、单圆/线型/随机多圆技能与油田）时，`(dx, dy)` 仍保持指向技能质心，而边净空项按实体 $i$ 矩形边界到**所有真实子圆（或有效油格）中最近边界**的有符号距离 $\max_c \text{clip}((r_c - \text{dist\_rect}(i, p_c)) / 100, -2, 2)$ 计算（单圆自然退化为精确圆净空，多圆/线型消除外包圆假覆盖）。

### 5. Spatial Entity Transformer 骨干

1. **输入投影层**：4 类实体独立线性投影 + 共享子圆 PointNet MLP，将全部 Token 映射至统一宽度 $d_{\text{model}}$；
2. **Spatial Entity Backbone**：$L_{\text{enc}}$ 层 Pre-LN Transformer（每层含带 Pairwise Attention Bias 的 Multi-Head Self-Attention 与 SwiGLU / 4d FFN），逐层推演开局接战、前排倒塌与破塔雪崩的多步级联因果。

**初期基准体量**：$d_{\text{model}} = 256$、$n_{\text{heads}} = 8$、$L_{\text{enc}} = 6\text{--}8$、条件协方差因子秩 $R = 4\text{--}6$，单程前向即可直接读取全部实体与全局头，总参数量约 **5M–8M**，兼顾长程多步物理表达力与毫秒级批量前向吞吐。

---

## 第三层：互斥门控、条件低秩存活协方差与物理组合

模型不把核心伤害作为孤立回归目标，也不在 `[CLS]` 上隐含拟合各兵种等级的核伤权重，而是直接从单程 Transformer 骨干读取全局门控与全量实体条件表征，并借助单位级低秩因子协方差刻画编队间的生死因果联动与真实核伤方差：

### 1. 全局头与两态互斥开关门控

从 `[CLS]` 全局汇聚表征直接输出：

- **两态互斥开关门控**：输出两个语义正交的 Sigmoid 标量，构成可关闭的全局存活压制结构：
  - **互斥开关** $q_{\text{mutex}} \in [0, 1]$：预测终局是否满足单边存活互斥（仅单方有存活者，即 `own_has_survivor ^ opp_has_survivor == 1` 为 `1`；超时双活或极罕见同归等非互斥终局为 `0`）；
  - **互斥胜率** $w \in [0, 1]$：预测互斥条件下己方为唯一存活方的概率（仅在真实互斥样本上监督）；
  - 由此确定性派生双侧存活压制门控：
    $$\gamma_{\text{own}} = q_{\text{mutex}} \cdot w + (1 - q_{\text{mutex}}), \qquad \gamma_{\text{opp}} = q_{\text{mutex}} \cdot (1 - w) + (1 - q_{\text{mutex}})$$
    正常互斥局（$q_{\text{mutex}} \to 1$）下 $\gamma_{\text{own}} + \gamma_{\text{opp}} \approx 1$，一方存活概率升高即从结构上压低另一方全体单位存活率并消除败方幽灵核伤；超时僵局（$q_{\text{mutex}} \to 0$）下 $\gamma_{\text{own}}, \gamma_{\text{opp}} \to 1$，互斥压制自动解除，允许双方独立输出存活单位；
- **压缩战斗总时长** $\hat{g}_{\text{end}} \in [0, 1]$（低权重辅助诊断头，拟合 $1 - e^{-T_{\text{end}} / \tau_{\text{fight}}}$）。

### 2. 实体核心输出：条件存活、低秩协方差因子与平均压缩存活时长

#### 1. `Unit` / `Summon` 独立双头存活指标 $\hat{s}_i^{\text{own}}, \hat{s}_i^{\text{turned}} \in [0, 1]$

保持 [`fight.md`](../document/fight.md) 中 `outcome.<side>.score` 与 `turned_score` 的非负无损契约不变；模型不将黑客转换或重生折算系数硬编码压缩进输出结构，而是对每个单位/空投召唤输出**两个独立且等尺度的 `[0, 1]` 有效核伤存活率头**（本方有效核伤存活率与被敌方黑客转换有效核伤存活率），由下游无参物理组合层聚合核伤：

- 依据 `catalog.json` 中的 `constants.reactor_score_rates`（`r_summon = summon`、`r_rebirth = rebirth`、`r_turn = team_changed`，当前均为 `0.25`）与各单位等级基础核伤，按**未重生满编基准**确定性计算每个实体的满编本方核伤常数 $C_i$ 与满编被转换核伤常数 $C_i^{\text{turned}}$（按 [`reactor_damage.md`](../../rules/reactor_damage.md) 单成员乘法取整规则）：
  - 初始编队：$C_i = M_i \cdot \text{score}(\text{type}_i, \text{level}_i)$，$C_i^{\text{turned}} = M_i \cdot \lfloor r_{\text{turn}} \cdot \text{score}(\text{type}_i, \text{level}_i) \rfloor$；
  - 空投召唤：$C_i = M_{\max} \cdot \lfloor r_{\text{summon}} \cdot \text{score}(\text{type}_i, 1) \rfloor$，$C_i^{\text{turned}} = M_{\max} \cdot \lfloor r_{\text{summon}} \cdot r_{\text{turn}} \cdot \text{score}(\text{type}_i, 1) \rfloor$；
- **重生单位 `0.25` 折算口径说明**：依据 [`reactor_damage.md`](../../rules/reactor_damage.md)，凡在战斗中阵亡并通过重生科技（如 `phoenix` 的 `quantum_reassembly`、`typhoon` 的 `field_reassembly`，对应展开战果 `alive_reborn`）复活且战终存活的成员，其核心得分须额外乘以重生系数 $r_{\text{rebirth}}$（当前为 **`0.25`**，与 `r_summon` / `r_turn` 连乘后对单成员向下取整）：
  $$\text{score}(\text{member}) = \left\lfloor \text{score}(\text{type}_i, \text{level}_i) \times r_{\text{summon}}^{\mathbb{I}(\text{summon})} \times r_{\text{rebirth}}^{\mathbb{I}(\text{reborn})} \times r_{\text{turn}}^{\mathbb{I}(\text{team\_changed})} \right\rfloor$$
  展开战果中的 `score_i` 与 `turned_score_i` **已按该规则计入每个重生存活成员的 0.25 折算**（初始单位若既重生又被黑客转换存活，其单成员核伤系数为 `0.25 × 0.25 = 1/16`，向下取整）。因此下方真实监督目标表征的是**经重生折算后的有效核伤存活率**（而非未加权的人头比例 `alive / M_i`）：若带重生科技的编队全员死亡并重生存活至战终，其物理存活人数比例虽为 `1.0`，但 $s_i^{\text{own}} \approx 0.25$（若同时被黑客转换存活，则 $s_i^{\text{turned}} \approx 0.25$，对应核心分约为未重生满编的 `1/16`）。模型无需另拆重生头即可直接保证组合层核伤守恒；
- 真实监督目标均严格归一化至 `[0, 1]`（当 $C_i^{\text{turned}} = 0$ 时 $s_i^{\text{turned}} = 0$）：
  $$s_i^{\text{own}} = \frac{\text{score}_i}{C_i} \in [0, 1], \qquad s_i^{\text{turned}} = \frac{\text{turned\_score}_i}{C_i^{\text{turned}}} \in [0, 1]$$
- 模型为己方实体 $i$ 输出两个对称 Sigmoid 分支 $\tilde{s}_i^{\text{own}}, \tilde{s}_i^{\text{turned}} \in [0, 1]$，经两态互斥开关门控分别耦合对应存活方（敌方无 `hacker` 或 $C_i^{\text{turned}} = 0$ 时，$\hat{s}_i^{\text{turned}}$ 硬掩码为 `0`）：
  $$\hat{s}_i^{\text{own}} = \gamma_{\text{own}}\tilde{s}_i^{\text{own}} \in [0, 1], \qquad \hat{s}_i^{\text{turned}} = \gamma_{\text{opp}}\cdot\mathbb{I}(\text{opp\_has\_hacker} \land C_i^{\text{turned}} > 0)\cdot\tilde{s}_i^{\text{turned}} \in [0, 1]$$
  *(对敌方实体 $j$ 严格镜像对称：$\hat{s}_j^{\text{own}}$ 受 $\gamma_{\text{opp}}$ 门控，$\hat{s}_j^{\text{turned}}$ 受 $\gamma_{\text{own}}\cdot\mathbb{I}(\text{own\_has\_hacker} \land C_j^{\text{turned}} > 0)$ 门控。)*

#### 2. 条件存活低秩因子协方差（v1 仅作用于 $s$）

仅把独立实体存活均值 $\tilde{s}_i$ 相加虽然给出无偏期望，但会因忽略单位间的生死正负联动（如破塔雪崩导致的同侧集体生/死、多路分兵相关性）而严重低估核伤方差。为在不暴露单位核伤权重 $C_i$、同时严格保证半正定且无模式坍缩的前提下建模编队间因果协方差，采用**低秩因子 + 对角残差（Low-Rank Factor + Diagonal）**参数化（v1 先仅作用于条件存活率 $s$，暂不对存活时长 $u$ 建协方差头）：

- **实体无量纲协方差因子输出**：在每个 `Unit` / `Summon` 实体的双条件分支上额外输出（共仅 $2(R+1)$ 个无量纲标量）：
  - 本方存活分支（己方有存活者时贡献给己方胜局核伤）：因子载荷向量 $\tilde{\mathbf{f}}_i^{\text{own}} \in \mathbb{R}^R$ 与特异残差标准差 $\tilde{\sigma}_i^{\text{own}} \ge 0$；
  - 被转换存活分支（敌方有存活者时通过 `hacker` 贡献给敌方）：因子载荷向量 $\tilde{\mathbf{f}}_i^{\text{turned}} \in \mathbb{R}^R$ 与 $\tilde{\sigma}_i^{\text{turned}} \ge 0$（对无 `hacker` 阵营或 $C_i^{\text{turned}} = 0$ 实体硬掩码置 `0`）；
- **活跃集与半正定条件协方差矩阵**：记己方存活分支活跃实体集为 $\mathcal{A}_{\text{own}} = \{i \in \mathcal{U}_{\text{own}}\}_{\text{own}} \cup \{j \in \mathcal{U}_{\text{opp}} : \text{own\_has\_hacker} \land C_j^{\text{turned}} > 0\}_{\text{turned}}$（按 `own` 与 `turned` 分支拼成载荷矩阵 $\tilde{F}_{\text{own}} \in \mathbb{R}^{|\mathcal{A}_{\text{own}}| \times R}$ 与残差向量 $\tilde{\boldsymbol{\sigma}}_{\text{own}}$），即构造恒保证半正定且旋转不变的条件存活协方差矩阵：
  $$\tilde{\Sigma}_{\text{own}}^{(s)} = \tilde{F}_{\text{own}}\tilde{F}_{\text{own}}^\top + \text{diag}(\tilde{\boldsymbol{\sigma}}_{\text{own}}^2) \succeq 0$$
  *(敌方存活分支严格镜像定义在活跃集 $\mathcal{A}_{\text{opp}}$ 上，得 $\tilde{\Sigma}_{\text{opp}}^{(s)} = \tilde{F}_{\text{opp}}\tilde{F}_{\text{opp}}^\top + \text{diag}(\tilde{\boldsymbol{\sigma}}_{\text{opp}}^2) \succeq 0$。)*

#### 3. `Structure` / `Device-Shield` 物理存活指标 $\hat{s}_i \in [0, 1]$

- 塔（`towers`）、建筑（`constructions`，城墙为 `alive_segments / 5`）与拦截器（`interceptors`）：直接监督终局物理存活比例；
- **独立战场护盾（`shields`：`contraption shield` 与 `battle_skill shield_airdrop` 含滞留与新释放）**：按游戏规则（`IsShortLifeTime == false, IsResetNextRound == true`，`ShieldRoundPolicy::ResetToMax`），所有非附着于单位的独立战场护盾在战终只要仍有剩余能量（已落地且未被击破），即跨回合留存并于下一回合恢复满能量（`retained: true`）；仅未落地或战中被击破归零者记 `retained: false`（旋风 `accumulator_shield` 战中临时衍生盾属 `SpawnedTemporary`，回合结束销毁且不进入 `outcome.shields`）。因此护盾存活标签统一为：
  $$s_i^{\text{shield}} = \mathbb{I}(\text{retained}_i) = \mathbb{I}(\text{max\_energy}_i > 0 \;\land\; \text{destroyed\_tick}_i \text{ 为空})$$

#### 4. 统一全质量平均压缩存活时长 $\hat{u}_i \in [0, 1]$

统一对 `Unit`、`Summon`、`Structure`、`Interceptor` 以及 **`Shield`** 设置单一独立 Sigmoid 头 $\hat{u}_i \in [0, 1]$，直接预测该实体**全质量（含终局存活与战中损失）的等效平均压缩存活时长**（不再额外构造重复监督的 $\hat{L}_i$；$\hat{u}_i$ 自身同时承担过程物理监督与多米诺倒塌序指标，且独立于 $\tilde{s}$ 与门控 $\gamma$ 避免反向污染条件存活率）：

- **通用定义**：将终局留存的有效质量视为存活至 $t = \infty \implies g(\infty) = 1$，将每条战中质量损失事件先逐条计算 $g(t_e) = 1 - e^{-t_e / \tau_0}$，再按质量加权求全编队均值：
  - **`Unit` / `Summon`**（直接消费 [`fight.md`](../document/fight.md) 的互斥三列表：`death_ticks` 单条质量 `1.0`、`rebirth_death_ticks` 非致命首次死亡单条质量 `1 - r_rebirth = 0.75`、`reborn_death_ticks` 重生后再退场单条质量 `r_rebirth = 0.25`，有效总成员数取 $M_i$，空投召唤取实际出场数 `spawned`）：
    $$u_i = \frac{1}{M_{\text{eff}}}\left(M_{\text{eff}}\,s_i^{\text{own,eff}} + \sum_{t \in \text{death\_ticks}} g(t) + (1 - r_{\text{rebirth}})\sum_{t \in \text{rebirth\_death\_ticks}} g(t) + r_{\text{rebirth}}\sum_{t \in \text{reborn\_death\_ticks}} g(t)\right)$$
    其中终局有效留存质量 $M_{\text{eff}}\,s_i^{\text{own,eff}} = (\text{alive} - \text{alive\_reborn}) + r_{\text{rebirth}}\cdot\text{alive\_reborn}$，保证全部质量权重之和严格等于 $M_{\text{eff}}$（例如全员在 $t_1$ 重生并存活至战终时 $u_i = 0.25 + 0.75\,g(t_1)$；若于 $t_2$ 再次阵亡则 $u_i = 0.75\,g(t_1) + 0.25\,g(t_2)$，物理连续且严格质量守恒）；当空投召唤未出场（`spawned == 0`）时对该头施加掩码跳过；
  - **`Structure` / `Interceptor` / `Shield`**：终局存活（节）取 `1.0`，战中被摧毁/击破（节）取 $g(\text{destroyed\_tick})$，多节建筑（城墙 5 节）按全部节数求均值；仅对未落地的空投盾（`max_energy == 0`）施加掩码跳过。

### 3. 无参确定性物理组合层

在物理组合层中直接用外部静态 `catalog.json` 算得的核伤常数 $C_i$ 与 $C_i^{\text{turned}}$（反映 `team_changed` 折算系数）组合双侧“对应方有存活者”下的**条件核伤均值与条件核伤方差**（未乘存活门控 $\gamma$）：

$$\tilde{\mu}_{\text{opp}} = \sum_{i \in \mathcal{U}_{\text{own}}} C_i \tilde{s}_i^{\text{own}} + \sum_{j \in \mathcal{U}_{\text{opp}}} C_j^{\text{turned}} \mathbb{I}(\text{own\_has\_hacker})\tilde{s}_j^{\text{turned}}$$

$$\tilde{\mu}_{\text{own}} = \sum_{j \in \mathcal{U}_{\text{opp}}} C_j \tilde{s}_j^{\text{own}} + \sum_{i \in \mathcal{U}_{\text{own}}} C_i^{\text{turned}} \mathbb{I}(\text{opp\_has\_hacker})\tilde{s}_i^{\text{turned}}$$

- **$O(N \cdot R)$ 无参条件核伤方差**（推理期绝不展开 $N \times N$ 矩阵，恒非负且无需网络记忆任何单位分值）：
  $$\tilde{v}_{\text{opp}} = \mathbf{c}_{\text{own}}^\top \tilde{\Sigma}_{\text{own}}^{(s)} \mathbf{c}_{\text{own}} = \left\|\sum_{i \in \mathcal{U}_{\text{own}}} C_i \tilde{\mathbf{f}}_i^{\text{own}} + \sum_{j \in \mathcal{U}_{\text{opp}}} \mathbb{I}(\text{own\_has\_hacker})\,C_j^{\text{turned}} \tilde{\mathbf{f}}_j^{\text{turned}}\right\|_2^2 + \sum_{i \in \mathcal{U}_{\text{own}}} C_i^2 (\tilde{\sigma}_i^{\text{own}})^2 + \sum_{j \in \mathcal{U}_{\text{opp}}} \mathbb{I}(\text{own\_has\_hacker})\,(C_j^{\text{turned}})^2 (\tilde{\sigma}_j^{\text{turned}})^2$$
  $$\tilde{v}_{\text{own}} = \mathbf{c}_{\text{opp}}^\top \tilde{\Sigma}_{\text{opp}}^{(s)} \mathbf{c}_{\text{opp}} = \left\|\sum_{j \in \mathcal{U}_{\text{opp}}} C_j \tilde{\mathbf{f}}_j^{\text{own}} + \sum_{i \in \mathcal{U}_{\text{own}}} \mathbb{I}(\text{opp\_has\_hacker})\,C_i^{\text{turned}} \tilde{\mathbf{f}}_i^{\text{turned}}\right\|_2^2 + \sum_{j \in \mathcal{U}_{\text{opp}}} C_j^2 (\tilde{\sigma}_j^{\text{own}})^2 + \sum_{i \in \mathcal{U}_{\text{own}}} \mathbb{I}(\text{opp\_has\_hacker})\,(C_i^{\text{turned}})^2 (\tilde{\sigma}_i^{\text{turned}})^2$$

再经两态互斥开关门控 $(\gamma_{\text{own}}, \gamma_{\text{opp}})$ 得到无条件期望双侧核心扣血、期望净血差，以及由全方差公式合成的**无条件净血差总方差**（同时吸收宏观胜负双峰分叉与胜/负内因果协方差散布）：

$$\widehat{\text{opp\_core\_dmg}} = \gamma_{\text{own}}\tilde{\mu}_{\text{opp}} = \sum_{i \in \mathcal{U}_{\text{own}}} C_i \hat{s}_i^{\text{own}} + \sum_{j \in \mathcal{U}_{\text{opp}}} C_j^{\text{turned}} \hat{s}_j^{\text{turned}}$$

$$\widehat{\text{own\_core\_dmg}} = \gamma_{\text{opp}}\tilde{\mu}_{\text{own}} = \sum_{j \in \mathcal{U}_{\text{opp}}} C_j \hat{s}_j^{\text{own}} + \sum_{i \in \mathcal{U}_{\text{own}}} C_i^{\text{turned}} \hat{s}_i^{\text{turned}}$$

$$\hat{D} = \widehat{\text{opp\_core\_dmg}} - \widehat{\text{own\_core\_dmg}} = \sum_{i \in \mathcal{U}_{\text{own}}} C_i \hat{s}_i^{\text{net}} - \sum_{j \in \mathcal{U}_{\text{opp}}} C_j \hat{s}_j^{\text{net}}$$

$$\widehat{\text{Var}}(D) = \gamma_{\text{own}}\tilde{v}_{\text{opp}} + \gamma_{\text{opp}}\tilde{v}_{\text{own}} + q_{\text{mutex}}\,w(1 - w)\,(\tilde{\mu}_{\text{opp}} + \tilde{\mu}_{\text{own}})^2$$

- **动态产兵核伤的已知极小缺口**：v1 明确**放弃监督预测场内动态产兵/分裂单位的存活得分**（`outcome.<side>.dynamic_score` 及敌方动态单位被转换得分 `dyn_turned_score`），不设动态残差输出头。训练期双侧核伤损失对齐**可归因核伤和**（`side.score - side.dynamic_score - dyn_turned_score`，避免将动态产兵分误差强行摊派成其他单位存活率的假梯度）；离线评测仍严格对照真实 `core_damage` 汇报误差，如实计入该极小缺口。
- 其中派生的归一化净存活指标 $\hat{s}_i^{\text{net}} = \hat{s}_i^{\text{own}} - (C_i^{\text{turned}} / C_i)\,\hat{s}_i^{\text{turned}} \in [-r_{\text{turn}}, 1]$ 仅作为归因统计量。下游由此直接读取：**期望净血差** $\hat{D}$、**互斥开关与互斥胜率** $(q_{\text{mutex}}, w)$、**赢/输条件核伤均值与方差** $(\tilde{\mu}_{\text{opp}}, \tilde{v}_{\text{opp}})$ / $(\tilde{\mu}_{\text{own}}, \tilde{v}_{\text{own}})$、**无条件总方差** $\widehat{\text{Var}}(D)$（必要时下游可对有界 $[0, S_{\text{own}}]$ 的 $(\tilde{\mu}_{\text{opp}}, \tilde{v}_{\text{opp}})$ 做零参数矩匹配 Beta 分布近似，依然无需网络记忆任何单位分值），以及实体归因与多米诺倒塌序 $\hat{u}_i$；残局精确斩杀与风险校验交由下游外层对手动作枚举与 Top-K 精确模拟器终审。

### 4. 跨回合留存状态与训练辅助监督头

除核心核伤、存活率与平均存活时长外，其余实体头按“跨回合留存状态”与“纯训练期诊断”两层组织（v1 不预测 `exp_gain`）：

| 层级 | 作用对象 | 输出头 | 监督口径 |
| --- | --- | --- | --- |
| 跨回合留存 | `Missile`（`Macro-Skill Token`） | **命中结果 `status`**（5 分类：`untriggered / hit / intercepted / absorbed / in_flight`） | 对全部导弹计算交叉熵；`untriggered` 对应跨回合留存。不预测导弹 `damage_real` / `kills`。 |
| 跨回合留存 | `Oil`（新释放 `sticky_oil_bomb`） | 战后留存比 / `retained` | 回归 / 二分类。 |
| 训练诊断 | `Missile`（`Macro-Skill Token`） | **锁定目标 `target` 指针**（与所有敌方候选实体 Token 及 1 个 `dynamic` 槽做双线性点积 Softmax） | 仅在 `status != untriggered` 掩码下计算交叉熵。 |
| 训练诊断 | `Unit` / `Summon` / `Structure` / `Interceptor` | 终局归一化残血比 `hp / max_hp` $\in [0, 1]$ | 仅在终局存活（`alive > 0` / `alive_segments > 0`）掩码下回归；其中 `max_hp` 取自展开战果的最后有效帧（含局内动态成长）。 |
| 训练诊断 | `Shield` | 终局归一化残盾比 `energy / max_energy` $\in [0, 1]$ | 仅在 `s_shield == 1` 掩码下回归。 |
| 训练诊断 | `Unit` / `Summon` | 过程诊断标量（`log1p(damage_real)`、`damage_taken / max_hp`） | 低权重辅助回归。 |

---

## 损失函数与训练协议

给定同一布局下采得的 $M \ge 1$ 条轨迹（Phase 0 全量默认 $M = 8$，同盘面多种子批内成组输入以便同时监督期望与条件协方差），总目标函数由四部分组成：

$$\mathcal{L}_{\text{total}} = \mathcal{L}_{\text{core}} + \lambda_{\text{cov}}\mathcal{L}_{\text{cov}} + \lambda_{\text{aux}}\mathcal{L}_{\text{aux}} + \lambda_{\text{cf}}(\mathcal{L}_{\text{delta}} + \mathcal{L}_{\text{rank}})$$

- **盘面总筹码归一化尺度**（消除前期 R1 小盘面与后期 R8+ 大盘面 10× 核伤量级差，同时对齐 BCE 与回归项尺度）：
  $$S_{\text{own}} = \sum_{i \in \mathcal{U}_{\text{own}}} C_i + \sum_{j \in \mathcal{U}_{\text{opp}}} \mathbb{I}(\text{own\_has\_hacker})\,C_j^{\text{turned}}, \qquad S_{\text{opp}} = \sum_{j \in \mathcal{U}_{\text{opp}}} C_j + \sum_{i \in \mathcal{U}_{\text{own}}} \mathbb{I}(\text{opp\_has\_hacker})\,C_i^{\text{turned}}$$
  $$S_{\text{board}} = \frac{1}{2}(S_{\text{own}} + S_{\text{opp}})$$

1. **核心战果主损失 $\mathcal{L}_{\text{core}}$**（在同布局 $M$ 条轨迹或其经验均值上直接回传，各分项带显式无量纲权重）：
   - **归一化端到端双侧核伤损失**：将预测与真实可归因双侧核伤分别除以 $S_{\text{own}}, S_{\text{opp}}$ 归一化至 `[0, 1]` 后计算无量纲 Huber 损失（$\delta$ 不宜过小，避免非对称焦灼局偏向中位数而非均值）；端到端核伤损失侧对 $q_{\text{mutex}}$ 施加 `stop_grad`，确保互斥开关仅由精确二分类标签驱动；
   - **两态互斥门控损失**：$q_{\text{mutex}}$ 的全样本 BCE + $w$ 仅在真实互斥样本（`y_mutex == 1`）上的掩码 BCE；
   - **条件实体存活监督（避免败局样本通过 $\gamma \tilde{s}$ 乘积双重压低 $\tilde{s}$）**：仅在 `own_has_survivor == 1`（或非互斥双灭 `(0, 0)`）样本上，监督己方条件存活率 $\tilde{s}_i^{\text{own}}$ 与敌方被转化条件存活率 $\tilde{s}_j^{\text{turned}}$（限己方含 `hacker` 且 $C_j^{\text{turned}} > 0$，敌方严格镜像对称）；建筑与护盾全样本监督物理存活率 $\hat{s}_i$；
   - **平均压缩存活时长损失**：独立头 $\hat{u}_i$ 在全部已出场/已落地实体上的全样本 Huber 损失；
2. **条件存活低秩协方差损失 $\mathcal{L}_{\text{cov}}$**（旋转不变、对恒零阵亡实体无奇异发散、直接以 $M' \ge 2$ 样本无偏协方差作监督）：
   - 对己方存活分支（筛选同布局中满足 `own_has_survivor == 1` 的 $M_{\text{own}}' \ge 2$ 条轨迹，不足 2 条时掩码跳过）在活跃实体集 $\mathcal{A}_{\text{own}}$ 上计算带贝塞尔校正的无偏经验样本协方差 $S_{\text{emp, own}}^{(s)} = \frac{1}{M_{\text{own}}' - 1}\sum_{m=1}^{M_{\text{own}}'} (\mathbf{s}_m - \bar{\mathbf{s}})(\mathbf{s}_m - \bar{\mathbf{s}})^\top$（敌方存活分支严格镜像计算 $S_{\text{emp, opp}}^{(s)}$），联合监督两项无量纲损失：
     - **实体对协方差对齐**：
       $$\mathcal{L}_{\text{cov\_elem}} = \frac{1}{|\mathcal{A}|^2}\left\|\tilde{\Sigma}^{(s)} - S_{\text{emp}}^{(s)}\right\|_F^2$$
     - **筹码方向投影方差一致性**（沿外部静态 `catalog` 权重 $\mathbf{c}$ 加权对齐条件核伤方差，防止大量低分杂兵稀释关键高价单位的协方差梯度，同时仍不要求网络记忆 $C_i$）：
       $$\mathcal{L}_{\text{var\_proj}} = \text{Huber}\!\left(\frac{\tilde{v}}{S^2},\; \frac{\mathbf{c}^\top S_{\text{emp}}^{(s)} \mathbf{c}}{S^2}\right)$$
3. **辅助与跨回合状态损失 $\mathcal{L}_{\text{aux}}$**：汇总导弹 `status`、油田留存、导弹 `target` 指针、残血比 `hp/max_hp`、残盾比 `energy/max_energy`、单位过程诊断与总时长 `g_end`（跨回合留存项赋予高于纯诊断项的权重）；
4. **反事实对照组损失（$\mathcal{L}_{\text{delta}} + \mathcal{L}_{\text{rank}}$）**：训练 Batch 保留完整的同 `group_id` 基准局与变体；按数据契约，同组 $\{L_0, L_1, \dots, L_m\}$ 共享同一组 $M$ 个随机种子（Common Random Numbers, CRN，默认 $M = 8$），以多种子组内均值 $\bar{D}(L) = \frac{1}{M}\sum_{m=1}^M D(L, s_m)$ 联合优化：
   - $\mathcal{L}_{\text{delta}}$：按基准局筹码尺度 $S_{\text{board}}(L_0)$ 归一化后的预测因果增量 $(\hat{D}(L_v) - \hat{D}(L_0)) / S_{\text{board}}(L_0)$ 对真实多种子均值增量 $(\bar{D}(L_v) - \bar{D}(L_0)) / S_{\text{board}}(L_0)$ 的 Huber 误差；
   - $\mathcal{L}_{\text{rank}}$：同组候选间的成对排序（Pairwise Margin / Logistic）损失，直接对齐 Bot 粗筛排序质量；对归一化组内均值差异低于微弱死区阈值（$|\bar{D}(L_a) - \bar{D}(L_b)| / S_{\text{board}}(L_0) < \epsilon_{\text{rank}}$）的近似平局对施加掩码跳过，避免残余微观随机抖动污染排序梯度。

---

## 评测体系、产物落盘与推理导出契约

### 1. 分层离线评测契约

每次训练评估必须在 [`../dataset/combat-outcome.md`](../dataset/combat-outcome.md) 定义的留出测试集上**按 4 个桶独立汇报**（不得混为一个总分掩盖短板）：

| 评测桶 | 核心考核指标 |
| --- | --- |
| **`Test-Real`** | 期望净血差 MAE / RMSE、条件与无条件核伤标准差/方差校准误差（对照 $M=8$ 经验方差）、互斥开关准确率与互斥局胜负准确率、胜率 Brier Score 与校准误差 ECE、实体存活与阵亡/破盾时间 MAE。 |
| **`Test-Cross`** | 陌生/跨流派错位对阵下的净血差 MAE 与胜率准确率（检验未过拟合人类 Meta）。 |
| **`Test-CF`（核心）** | 组内候选排序 **Spearman / NDCG / Pairwise 准确率**、因果增量 **$\Delta$-MAE**，并按 `spatial` / `unit` / `tech_equip` / `device_struct` / `battle_skill` **5 大主题分别拆表**；同时单列导弹 `status` 准确率与 `target` Top-1 命中率。 |
| **`Test-Probes`** | 最小物理探针单调性通过率（打击技能压头致死 vs 放空存活、前后排互换血差下降、导弹遇反导/护盾状态切换、黑客转犀牛净分反转）。 |

### 2. 训练产物落盘与推理导出契约

模型训练产物统一落盘于非 Git 目录 `work/models/outcome_<version>/<run_id>/`：

```text
work/models/outcome_<version>/<run_id>/
├── config.json              # 网络结构、协方差因子秩 R、损失权重、训练超参
├── manifest.json            # datatype_version、game_build、catalog_sha256、dataset manifest hash、git commit
├── checkpoints/
│   ├── best.pt              # 验证集核心排序/综合指标最优权重
│   └── last.pt              # 末轮权重
├── export/
│   ├── model.onnx           # 动态 batch 与动态实体数 N 的标准推理图
│   └── encoder_config.json  # 词表索引、归一化常数、RBF 中心等编码元数据
└── eval_report.json         # 四桶完整离线评测报告
```

- **单一真源与版本校验**：离线训练与下游 Bot 推理共用同一套特征编码规范与 `encoder_config.json`，消除 train-serve skew；推理加载模型前必须比对当前会话 `mechcore rpc catalog` 的 `build` / 哈希与 `manifest.json`，不一致时明确拒绝或告警。

---

## 待决问题

1. **高密度线型技能（如 `ion_blast`）子元表示简化**：`ion_blast` 展开包含 60 次连续沿线子打击，全量保留 60 个子圆进 PointNet 与“等距稀疏下采样（如 10–15 点）”或“连续线段参数 + 频次编码”之间的精度与耗时权衡，待 Phase 0 消融确认。
2. **科技机制词条粒度**：`catalog.json` 中 `technologies.*.*.mechanics[].tag` 包含 40 余类机制标签，v1 是全量按原 tag 展开 multi-hot（区分 `ignores_emp` 双轨），还是仅保留高频核心机制子集、其余交由科技 ID 嵌入吸收，待 Phase 0 消融确认。
3. **连续缩放与距离基标定**：阵亡时间缩放常数 $\tau_0$ 与 Pairwise Edge Bias 的 8 组高斯 RBF 中心/带宽，待首批 `outcome_<version>` 数据落盘后按真实阵亡中位帧与交战距离分布标定。
4. **推理期对称集成（TTA）策略**：默认单次前向满足毫秒级粗筛；是否对 Top-K 候选开启水平镜像 / 红蓝双视角平均（2× 或 4× TTA）由在线延迟预算与精排收益决定。
5. **低秩协方差因子秩 $R$ 与存活时长协方差扩展**：当前 v1 仅对条件存活率 $s$ 建模低秩协方差 $\tilde{\Sigma}^{(s)}$；最优因子秩 $R$（如 `4 / 6 / 8`）、是否在后续版本中对全样本压缩存活时长 $u$ 追加低秩协方差 $\Sigma^{(u)}$ 以进一步强化跨阵营多米诺因果表征，以及残局斩杀场景下下游矩匹配 Beta 分布的尾部校准表现，待 Phase 0 基线与外层对手搜索实测后再定。
