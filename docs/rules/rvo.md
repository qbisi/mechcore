# RVO 避障移动（RVO）

目标构建执行定点采样 RVO（Reciprocal Velocity Obstacles）避障，复现原生 `GRPF.RVO.Sampled.Agent`、`RVOAgentFixed` 与 `RVOControllerFixed` 的具体战斗移动行为，而非通用 RVO 算法推导。其近邻空间索引见 [quadtree.md](quadtree.md)，单位输入字段见 [unit-rules.md](../spec/simulation/unit-rules.md)。

求解器接收两类代理：所有存活机甲，以及所有启用碰撞的存活建筑。建筑作为锁定的不可移动地面代理参与求解，自身不避让任何对象，但近邻必须避让它；对友军可穿越的己方建筑仍占近邻名额，但在构造速度障碍时跳过。地图中立 `FightCrystal` 中碰撞优先级 `>= 2` 者按各自优先级所在层注册为不可移动代理（坐标向下取整至整米，内外半径取水晶半径，见 [map.md](map.md)）。

## 坐标与数值规则

RVO 运行在世界坐标水平面上并平移为非负坐标：`RVO.x = world.x + 400 m`、`RVO.y = world.z + 400 m`。世界高度 `world.y` 当前未参与避障。

所有位置、半径、速度、时间与权重均为有符号 Q32.32 原始整数（米制配置先量化到 `1 mm` 再转 Q32.32），并严格遵循以下原生运算语义：

- 乘法遵循原始整数截断与回绕；除法先对绝对值四舍五入再恢复符号；向量除法使用共享倒数。
- `FPoint.op_LessThan` 及相关比较将差值不超过 `43` 个原始刻度（raw）的两值视作相等（至少差 `44` raw 才为严格不等），与哨兵值比较恒返回假。
- `FPoint.Min/Max` 在两参数位于 43-raw 容差内等价时返回第二个参数。
- 平方根、三角函数与指数函数采用原生 `Fastest` 定点近似；碰撞分支的 `centerMagnitude < radius` 同样采用 43-raw 容差比较。

## 四帧双缓冲管线

普通逻辑帧约 `0.05 s`，RVO 每 4 帧求解一次。每个 RVO 边界按固定 7 步执行：

1. 发布上一次求解得到的目标点偏移与速度；
2. 用刚发布的结果更新每台机甲的当前速度；
3. 为碰撞建筑与存活机甲装配本轮代理输入；
4. 使用 `tree_position` 构建四叉树并自底向上汇总各节点最大已发布速度；
5. `BufferSwitch` 将代理位置切换为当前 `position`，再查询四叉树；
6. 为所选近邻构造速度障碍（VO）并求解新速度；
7. 将新目标点偏移与速度写入求解器缓冲，待下一四帧边界发布。

开战时已存在的机甲按 `FightTeam.OnFightStart` 排序激活序（即 `FightUtility.ActorComparer`，含 43-raw `z` 轴容差）进入输入列表，且不因阵营转换改变；战中新增代理按创建顺序追加在末尾。

`MotionController.Move` 仅在 RVO 边界前（计数器为 `3`）向代理提交目标与期望速度，其余 3 帧直接返回；当机甲在该帧切换状态而未调用 `Move` 时沿用 4 帧前输入。停止移动不受节流限制。

### 首棵树

新采样代理构造时即发布真实 `Position`，但求解器内部位置缓冲仍为零，且首次 `BuildQuadtree` 早于首次 `BufferSwitch`。因此新代理首边界满足 `tree_position = (0, 0)`、`position = 当前真实位置`；后续边界 `tree_position` 为上一边界位置。

战中新增代理具有相同行为：侧翼行军单位抵达时（`SuperDeploymentController.FinishTranvel` → `RVOControllerFixed.Active`）、召唤单位创建时、复活单位重新入场时（`MotionController.EnterFight`，初始速度为零）均经历零坐标首棵树。扩容与查询细节见 [quadtree.md](quadtree.md#零坐标的首棵树)。

## 代理输入与碰撞层

代理输入包含稳定 `key`、`main_layer`（`Underground=0` / `Ground=1` / `Air=2`，不同主层互不感知）、`layer`、`collides_with`、`group`（阵营 ID）、`team` / `team_radius`（松散阵型同队间距）、`locked`、双缓冲位置、速度与期望目标、内外半径、`size`（`Xs < S < M < L`）及权重 `priority`。潜地能力接管期间覆盖其中字段：潜入/破土期锁定优先级 `11`、权重 `1`，地下期 `main_layer` 切为 `Underground`。

碰撞层按优先级 `p` 分配：可移动代理占偶数位 `2p - 2` 并接纳自身及全部更高位；不可移动建筑占奇数位 `2p - 1` 且 `collides_with = 0`。普通碰撞建筑取优先级 `10`、`size = M`、半径为宽度一半；可部署建筑取配置 `pathfinding_collider_priority`（城墙为 `5`），并在同时满足 `IsEnableBlock`、`blockWidth > 0`、`defaultActorVisibility < 2` 时由 `RVOControllerFixed.RefreshGroup` 标记友军可穿越（城墙可穿、炮台 `blockWidth == 0` 不可穿）。

## 近邻筛选与速度障碍

每个代理从四叉树按序保留最多 20 个近邻（排除自身、不同 `main_layer`、不满足 `collides_with & layer != 0` 及超出叶查询半径平方者），等距平局严格保持四叉树遍历序。

令 `center = other.position - self.position`：

- **异组近邻**：`offset = (0, 0)`、`radius = self.outer + other.inner`、`inverse_horizon = 100`（`0.01 s`）。
- **同组近邻**：`other.locked` 时避让份额 `s = 1`，否则 `s = other.priority / (self.priority + other.priority)`（和 `<= 0` 取 `0.5`）；`other_optimal = Lerp(other.current_velocity, other.desired_velocity, clamp(2s - 1, 0, 1))`，`offset = Lerp(self.current_velocity, other_optimal, s)`。`self.size < other.size` 时双方用内半径，否则用外半径；具有相同非零 `team` 时一律用 `team_radius`。时间窗口固定 `12 s`。
- **VO 几何**：基础权重 `weight_factor = max(1, 1 + 4 * exp(-((|center|^2 / radius^2)^2)))`。中心距在 43-raw 容差下严格小于组合半径时构造已碰撞分离线（响应系数 `0.3`、`inverse_delta_time = 1 / (4 * logic_delta)`）；否则用 `Atan2Fastest`/`AcosFastest`/`SinFastest`/`CosFastest` 投影两条切线、截断线与远端圆弧，有效梯度乘以 `2 * weight_factor`，正权重再加 `Q32_ONE`。贴边容差导致余弦超 `1` 产生 `NaN` 切线时必须原样保留，不得钳制或转入碰撞分支。

## 速度求解

求解前取所有 VO 最大正穿透深度，对期望速度与目标偏移施加顺时针破缺偏置：`bias = min(0.1, max_penetration / |desired_velocity|)`（模长 `< 0.001` 时保持向量不变但仍检 VO）。

- 偏置后期望速度未落入任一 VO 时直接保留原始目标偏移与 `desired_speed`。
- 否则分别从 `current_velocity` 与偏置后 `desired_velocity` 启动两条 50 步梯度轨迹，评分更低者胜出（容差内相等取第二条）：
  - `step_size = FPoint.Max(outer_radius, 0x33333333 * desired_speed)`（遵循 43-raw 等价取第二操作数）；
  - `step = (1 - Q32(i) / Q32(50))^2 * step_size`，`point += normalize(gradient) * step`；
  - 仅当新评分低于当前最优至少 `44` raw 时替换；
  - 单点评分含四项：最高权重**单条** VO 梯度（不累加）、指向偏置期望速度吸引项（`0.1`）、超 `max_speed` 惩罚（`3`）、超 `desired_speed` 惩罚（两个分别截断的 `0.1` 项相加）。
- 最优 `point` 直接作为新目标点偏移，求解速率为 `FPoint.Min(|point|, max_speed)`。

旁路诊断探针通道（`rvo_solve`、`rvo_neighbour`、`rvo_vo`）见 [adapter.md](../../mechcore-tools/docs/adapter.md#record_replay_round) 与 [cli.md](../../mechcore-tools/docs/cli.md#probe-query)。

## 锚点

- 四帧管线与代理生命周期：`RVOSimulatorFixed.DoFixedUpdate`、`GRPF.RVO.Simulator.FixedUpdate`、`GRPF.RVO.Simulator.BuildQuadtree`、`GRPF.RVO.Simulator.DoAddAgents`、`GRPF.RVO.Simulator.DoRemoveAgents`、`FightTeam.OnFightStart`、`FightUtility.ActorComparer`
- 移动提交与新代理激活：`MotionController.Move`、`MotionController.ChangeToStopState`、`MotionController.EnterFight`、`SuperDeploymentController.FinishTranvel`、`RVOControllerFixed.Active`、`RVOControllerFixed.RefreshGroup`
- 采样近邻与速度求解：`GRPF.RVO.Sampled.Agent.BufferSwitch`、`GRPF.RVO.Sampled.Agent.CalculateNeighbours`、`GRPF.RVO.Sampled.Agent.InsertAgentNeighbour`、`GRPF.RVO.Sampled.Agent.CalculateVelocity`、`RVOAgentFixed.CalculateVelocity`
- 定点容差比较与极值：`FPoint.op_LessThan`、`FPoint.Min`、`FPoint.Max`

## 未确立

- 原生构建中“垂直高度范围无重叠的近邻不生成 VO”与“处于手动控制下的代理跳过求解”两处分支尚未在模拟器中建模。
- 静态多边形障碍物（obstacles）及高竞争 20 近邻截断边界尚未覆盖。
