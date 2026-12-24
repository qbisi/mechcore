# RVO 避障移动规范（RVO）

## 范围

本契约定义目标构建所执行的定点采样 RVO（Reciprocal Velocity Obstacles）避障模型：代理输入、四帧双缓冲管线、近邻如何生成速度障碍（VO）以及最终速度如何求解。它复现原生 `GRPF.RVO.Sampled.Agent`、`RVOAgentFixed` 与 `RVOControllerFixed` 的战斗移动行为，而非通用 RVO 库；本文档中的任何细节均应理解为该构建的具体实现而非通用算法推导。

实现位于 `crates/simulation/src/fight/rvo.rs`，由战斗主循环经 `crates/simulation/src/fight/motion.rs::step_rvo` 驱动；其查询的近邻索引由 [quadtree.md](quadtree.md) 定义。

本模块只负责代理间避障。攻击目标选择使用 `crates/simulation/src/fight/search.rs` 中的另一套四叉树，两者的数据结构、容量上限与遍历规则互不相同，不得混用。

求解器接收两类代理：所有存活机甲，以及所有启用碰撞的存活建筑。建筑作为锁定的不可移动地面代理参与求解，自身不避让任何对象，但周围近邻必须避让它。己方建筑对友军呈可穿越语义时，友军仍将其计入近邻名额，但在构造速度障碍时忽略它。

RVO 的私有双缓冲、近邻列表与速度障碍列表不作为任何外部文档的输入，也不进入布局文件或 MCFR 录制的入哈希表；模拟器始终从公开可恢复的机甲、建筑与移动状态重新推导它们。需要观测这些内部状态时使用 RVO 仪表盘通道（[mcfr.md](../mcfr/mcfr.md#仪表盘通道)）。

地图上的中立 `FightCrystal` 属于地图固有对象。`layout.map_id` 选定地图后，内核将[地图目录](../../../catalogs/README.md)中所有碰撞优先级 `>= 2` 的中立水晶按各自优先级所在层注册为不可移动代理，坐标向下取整至整米，内外半径均取水晶半径；具体筛选规则见 [map.md](../../rules/map.md)。

## 坐标与数值规则

RVO 运行在世界坐标系的水平面上：

```text
RVO.x = world.x + 400 m
RVO.y = world.z + 400 m
```

该平移不改变任何距离，仅确保原生 RVO 坐标保持非负。世界高度 `world.y` 在本模块中不参与避障；原生构建有两处本模块未建模的分支：对垂直范围无重叠的近邻不生成 VO，以及对处于手动控制下的代理跳过求解（见[待决问题](#待决问题)）。

位置、半径、速度、时间与权重全部以有符号 Q32.32 原始整数运算。单位配置中的米制数值先量化到 `1 mm` 再转入 Q32.32。任何中间值都不得转成 `f32` 或 `f64` 再转回，以下每条规则都直接决定逐帧一致性：

- 乘法遵循原生原始整数截断与回绕路径；
- 除法先对绝对值四舍五入，再恢复符号；
- 向量除法先计算单个共享倒数，再分别乘以各分量；
- `FPoint.op_LessThan` 将差值不超过 `43` 个原始刻度（raw）的两值视作相等，即至少相差 `44` raw 才为真；`op_GreaterThan`、`op_GreaterThanOrEqual` 与 `op_LessThanOrEqual` 采用同一容差，且四者与哨兵值比较均返回假；
- `FPoint.Min/Max` 在两参数于容差内等价时返回第二个参数，因此参数顺序属于契约行为；
- 平方根、三角函数与指数函数采用与目标构建一致的 `Fastest` 定点近似实现。

碰撞分支的 `centerMagnitude < radius` 同样使用 43-raw 容差比较（`FPoint.op_LessThan`），因此处于 43 raw 容差内的贴边接触会进入非碰撞切线路径而非碰撞分离线路径。

## 四帧双缓冲管线

单个普通战斗逻辑帧约为 `0.05 s`，RVO 每隔 4 帧求解一次。每个 RVO 边界严格按以下顺序执行：

1. 发布上一次求解得到的目标点偏移与速度；
2. 用刚发布的结果更新每台机甲的当前速度；
3. 为碰撞建筑与存活机甲装配本轮代理输入；
4. 使用 `tree_position` 构建四叉树并自底向上汇总各节点的最大已发布速度；
5. 将代理位置切换（BufferSwitch）为当前 `position`，随后查询刚建好的四叉树；
6. 为所选近邻生成速度障碍并求解新速度；
7. 将新目标点偏移与速度写入求解器缓冲，留待下一个四帧边界发布。

开战时已存在的机甲按 `FightTeam.OnFightStart` 激活已排序机甲的顺序进入输入列表，即与机甲更新一致的 `FightUtility.ActorComparer` 顺序（包含其 43-raw 的 `z` 轴容差比较）。该顺序在开战时固定，不因后续阵营转换而改变；战斗中途新增的代理按创建顺序追加在末尾。录制身份 ID 绝不能替代上述顺序。

由此，一个完整的 RVO 周期将“求解”与“生效”隔开。在单个战斗逻辑帧内，机甲移动先消费当前已发布的目标与速度，此后该帧若恰逢 RVO 边界才执行新一轮求解。

求解器接收的移动意图来自 `MotionController.Move` 最近一次写入；而 `Move` 仅在 RVO 边界前的更新（`RVOSimulatorFixed` 计数器为 `3`）才向代理提交目标与速度，其余 3 帧直接返回。因此，当机甲在边界帧处于移动态时，目标点及 `CalculateMoveSpeed` 依据朝向与已发布速度算出的期望速度取自该边界帧本身；当机甲在该帧切换状态而未调用 `Move` 时，则沿用 4 帧前的输入。`StopMove` 不受此节流限制。

### 首棵树

原生采样代理在构造时即写出公开 `Position`，但求解器内部位置缓冲仍保持为零，且首次 `BuildQuadtree` 先于首次 `BufferSwitch` 执行。因此每个新代理的首个 `tree_position` 恒为 `(0, 0)`，而紧随其后的近邻查询已使用真实 `position`：

```text
首个边界：tree_position = (0, 0)，        position = 当前真实位置
后续边界：tree_position = 上一边界位置，   position = 当前真实位置
```

模拟器通过 `rvo_first_tree_pending` 显式复现这一过程；它并非数值抖动，也不能通过跳过首次求解替代。

战斗中途新创建的代理具有相同的首棵树行为：
- 侧翼行军单位在抵达时创建代理（`SuperDeploymentController.FinishTranvel` 调用 `RVOControllerFixed.Active`），因此其后的首棵树将该小队全部成员读作 `(0, 0)`，而各自查询已使用真实坐标，使同批抵达的成员在首次求解中互不出现在对方近邻内；
- 召唤单位在创建时即生成代理（现身期间锁定），随后的首棵树同样将其读作零坐标，直到再下一个边界才以真实位置参与近邻建树；
- 复活单位在重新入场时重建代理（`MotionController.EnterFight`），同样经历零坐标首棵树，且首次求解时初始速度为零。

模拟器以 `rvo_new_agent` 标记此类代理，直至其完成首棵树构建。零坐标首棵树在叶容量与节点数组扩容下的查询语义见 [quadtree.md](quadtree.md#零坐标的首棵树)。

## 代理输入

| 字段 | 含义 |
| --- | --- |
| `key` | 单位或建筑命名空间内的稳定标识 |
| `main_layer` | `Underground=0`、`Ground=1`、`Air=2`；不同主层直接互不感知 |
| `layer` | 由碰撞优先级派生的单个位标志 |
| `collides_with` | 查询代理接纳的候选层位掩码 |
| `group` | 避障分组标识；内核当前填入阵营 ID |
| `team` / `team_radius` | 代理所属同队标识（`0` 表示无）及与同组同队代理保持的间距半径；内核对启用松散阵型科技的单位填入其单位类型与对应半径 |
| `locked` | 不可移动代理为 `true`，全部避让责任由近邻承担；其求解速度恒为零且无期望速度 |
| `tree_position` | 本轮建树使用的旧内部位置 |
| `position` | 近邻查询与全部 VO 构造使用的当前位置 |
| `current_velocity` | 由上一次发布的目标与速度推导出的当前速度 |
| `desired_velocity` | 由本帧目标方向与期望速度推导出的期望速度 |
| `desired_target_delta` | 从当前位置指向原始移动目标的位移向量 |
| `desired_speed` | 本帧请求的期望速率 |
| `max_speed` | 速度上限，供四叉树可达范围与超速惩罚使用 |
| `published_calculated_speed` | 上一次已发布的求解速率，供四叉树节点汇总最大值 |
| `radius_outer` / `radius_inner` | RVO 外/内半径（区别于 MCFR 碰撞半径字段） |
| `size` | 原生有序体型枚举 `Xs < S < M < L` |
| `priority` | 同组内分配避让责任比例的 Q32.32 权重 |

单位的 `outer_radius`、`inner_radius`、`size`、`collider_priority` 与 `priority` 来自[单位数值配置](unit-rules.md)的 `units.*.rvo`。潜地类移动能力接管代理期间（`fight/underground.rs`）会覆盖其中部分字段：潜入或破土阶段将代理锁定在碰撞优先级 `11`、权重 `1`（在下个边界将其当前速度归零），处于地下期间则将 `main_layer` 切为 `Underground`。配置约束要求 `inner_radius <= outer_radius`、`priority` 位于 `0..=1` 且 `collider_priority` 位于 `1..=10`。

### 碰撞层

对于优先级 `p`，可移动代理占用偶数位 `2p - 2`，并接纳自身层及全部更高位；不可移动建筑占用奇数位 `2p - 1`，并将自身的 `collides_with` 设为 `0`。普通碰撞建筑取优先级 `10`、`size = M`、内外半径均取建筑宽度的一半且 `locked = true`。可部署建筑改用配置行中的 `pathfinding_collider_priority`（例如城墙为 `5`），并在同时满足 `IsEnableBlock`、`blockWidth > 0` 与 `defaultActorVisibility < 2` 时标记 `passable_by_own_group`（对应 `RVOControllerFixed.RefreshGroup` 设置 `ignoreSameGroup`：例如城墙区块对友军可穿越，而 `blockWidth == 0` 的炮台对友军不可穿越，友军需绕行）。地图中立水晶同样使用自身 `pathfindingColliderPriority`，内外半径均取水晶半径。

碰撞层过滤具有方向性：仅当 `query.collides_with & candidate.layer != 0` 时候选才成为近邻。因此建筑自身不避让任何对象，而机甲查询仍会命中高优先级建筑层。标记为 `passable_by_own_group` 的候选仍会被同组代理选入 20 个近邻名额并占据席位，直到构造速度障碍阶段才被跳过，从而既允许友军穿墙又保留名额占位效应。

## 近邻筛选

每个代理从四叉树中最多保留 20 个近邻，候选按以下顺序过滤：

1. 排除自身 `key`；
2. 排除不同 `main_layer`；
3. 排除不被查询代理 `collides_with` 掩码接纳的 `layer`；
4. 要求当前坐标距离平方严格小于叶节点查询范围平方；
5. 按距离升序插入结果集并截断为前 20 项。

等距候选绝不插在已有等距项之前，因此四叉树遍历顺序唯一决定平局归属。输入装配顺序、叶链表顺序与分支访问顺序均属于确定性状态，事后绝不可按 ID 重排。

## 由近邻构造速度障碍

令相对位置向量 `center = other.position - self.position`。

### 异组近邻

不同分组使用极短的时间窗口：

```text
offset          = (0, 0)
radius          = self.outer + other.inner
inverse_horizon = 100        # 0.01 s
```

算法本身只比较 `group` 是否相等；内核将阵营 ID 填入 `group`，RVO 模块不将其解释为敌我隶属关系。

### 同组近邻

同组近邻先计算查询代理分担的避让份额 `s`：

```text
other.locked:                  s = 1
一般情形：                      s = other.priority / (self.priority + other.priority)
两者权重之和 <= 0：             s = 0.5
```

随后构造协同速度中心：

```text
other_optimal = Lerp(other.current_velocity,
                     other.desired_velocity,
                     clamp(2s - 1, 0, 1))
offset        = Lerp(self.current_velocity, other_optimal, s)
```

半径选择是不对称的：当查询代理的 `size` 小于近邻时，双方均采用内半径；否则双方均采用外半径。若两者具有相同的非零 `team`，则不论体型大小，一律改用双方的 `team_radius`。同组时间窗口固定为 `12 s`，即 `inverse_horizon = 1/12`。

### 速度障碍几何

每个 VO 的基础权重为：

```text
weight_factor = max(1, 1 + 4 * exp(-((|center|^2 / radius^2)^2)))
```

若当前中心距严格小于组合半径，则构造已碰撞分离线，响应系数为 `0.3`，`inverse_delta_time = 1 / (4 * logic_delta)`。该比较针对近似模长使用 43-raw 容差比较；处于 43 raw 容差内的贴边接触不进入碰撞分支。

未碰撞时，相对位置与半径向速度空间投影为两条切线、一条截断线与一条远端圆弧。切线角使用定点近似 `Atan2Fastest`、`AcosFastest`、`SinFastest` 与 `CosFastest` 计算。给定候选速度，VO 返回离开禁区的梯度与穿透深度；有效梯度乘以 `2 * weight_factor`，正权重再额外加上一个原始 `Q32_ONE`。沿途所有判定均使用容差比较，包括：碰撞分离线距离 `>= 0`、截断距离 `<= 0`、两条切线距离 `>= 0`、圆弧两项点积 `> 0` 与 `< 0`、较近切线比较 `<`，以及正权重判定 `> 0`。距离边界不超过 43 raw 的候选速度落入禁区一侧。

贴边容差可能导致半径略大于近似距离的候选进入切线路径，此时余弦值超过 `1`，`Acos` 与切线向量变为 `NaN`。必须原样保留这些无效切线：它们的距离比较全部返回假，使该 VO 不贡献梯度；绝不可钳制余弦值或将其改写为碰撞分离线。

## 速度求解

求解前，先取所有 VO 中最大的正穿透深度，对期望速度与目标偏移施加顺时针对称破缺偏置：

```text
bias = min(0.1, max_penetration / |desired_velocity|)
desired += clockwise_tangent(desired) * bias
target  += clockwise_tangent(target)  * bias
```

若 `desired_velocity` 的模长小于 `0.001`，则保持向量不变，但仍照常判定其是否落入任一 VO 内。

- 若偏置后的期望速度未落入任何 VO，直接保留原始目标点偏移与 `desired_speed`。
- 若落入至少一个 VO，则分别从 `current_velocity` 与偏置后的 `desired_velocity` 启动两条梯度追踪轨迹，取最终评分更低者；若两条轨迹评分在容差内相等，选第二条。

每条轨迹严格执行 `50` 次迭代：

```text
step_size = max(outer_radius, 0x33333333 * desired_speed)
remaining = 1 - Q32(step_index) / Q32(50)
step      = remaining^2 * step_size
point    += normalize(gradient) * step
```

其中 `step_size` 的最大值必须使用原生 `FPoint.Max`（含 43-raw 容差与等价时取第二操作数的规则）：例如半径 `6 m` 与 `30 m/s` 期望速度的五分之一仅相差 6 raw，因此即便后者略小也会按第二操作数规则胜出；改用普通整数取大会改变轨迹并在 4 帧后导致已发布速度分歧。

首次评估无条件成为当前最优解；此后仅当新评分低于当前最优至少 `44` raw 时才替换。单点梯度评分由四项组成：

- 所有 VO 中权重最高的**单条**梯度（绝不对多条 VO 梯度求和；仅当后续 VO 权重在容差意义下严格 `>` 当前最大者时才替换）；
- 指向偏置后期望速度的吸引项，权重 `0.1`；
- 超出 `max_speed` 的惩罚项，权重 `3`（仅当速度在容差意义下严格 `>` 上限时触发）；
- 超出 `desired_speed` 的惩罚项，权重为两个分别截断后的 `0.1` 项相加。

最优 `point` 直接作为新的目标点偏移，求解速率取 `FPoint.Min(|point|, max_speed)`（因此模长距 `max_speed` 不足 43 raw 时会被 `FPoint.Min` 规则解析为 `max_speed`）。此处不再乘以时间步长：目标点偏移与速率是原生 `CalculateVelocity` 的两个独立输出。

## 确定性不变量

任何对本模块的修改都必须保持以下全部不变量：

- 水平面坐标平移及“不参与世界高度判断”语义保持不变，直至原生高度重叠与手动控制分支被正式建模；
- 保留全部 Q32.32 运算规则，包括 43-raw 容差、`Min/Max` 等价取第二参数、向量除法共享倒数以及 `Fastest` 定点近似；
- 碰撞分支保持 43-raw 容差比较（`FPoint.op_LessThan`），并在贴边容差走切线路径时保留 `NaN` 切线；
- 保持七步边界执行次序，以及“求解”与“生效”之间相隔一个完整四帧周期的延迟；
- 保持首棵树的零 `tree_position` 行为；
- 等距近邻平局严格按四叉树遍历顺序裁决，绝不按 ID 重排；
- 保持同组按体型大小不对称选择内/外半径的规则；
- 保持恰好 50 次追踪迭代及 44-raw 的最优解替换阈值；
- 保持按单条最高权重 VO 梯度评分，绝不改为多条累加。

## 保真边界

本契约忠实复现目标游戏构建在已覆盖路径上的避障行为，而非对通用 RVO 算法的理论推导；超出覆盖范围的任何行为推论均未经证实。

已覆盖范围：地面、空中与地下编队单位移动，包含单近邻与多近邻避障、密集多编队穿插行军、碰撞建筑与地图中立水晶，以及阵营转换触发的分组切换。

未覆盖范围：

- 静态多边形障碍物（obstacles）；
- 尚未在覆盖场景中触发的高竞争 20 近邻截断与排序边界；
- 尚未触及的单位类型及其余未触发的内部条件分支。

仪表盘通道仅用于研究与定位分歧（[mcfr.md](../mcfr/mcfr.md#仪表盘通道)），不可替代完整 MCFR 内容哈希，也不属于布局字段。

## 待决问题

**`group` 是否应正式绑定为阵营语义？** 当前模块只比较分组标识是否相等，而内核将阵营 ID 填入其中。需要明确该字段究竟是调用方可自由赋值的透明分区键，还是固定表示阵营从而禁止调用方另作他用。

**高度重叠与手动控制分支。** 原生构建对垂直范围无重叠的近邻不生成 VO，并跳过受手动控制代理的求解；两处分支目前均未建模。真机 `rvo_neighbour`（`other_elevation`）与 `rvo_solve`（`manual`）仪表盘通道可观测战斗是否触及它们。

**碰撞建筑应建模为代理还是静态边界？** 当前碰撞建筑作为带合成优先级、体型与半径的锁定代理进入 20 近邻配额，在密集场景下会占用近邻名额并挤掉重要单位。若将其拆分为独立静态几何层，虽可消除占位耦合，但会偏离原生行为并引入第二套避障路径。
