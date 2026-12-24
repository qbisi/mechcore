# RVO 四叉树（Quadtree）

本规则描述目标构建采样 RVO（[rvo.md](rvo.md)）所使用的代理近邻空间索引 `GRPF.RVO.RVOQuadtree`，与索敌目标四叉树完全独立。叶节点容量、头插链表顺序、分裂重排、数组翻倍脱落行为、分支访问顺序与 Q32.32 容差比较共同决定等距候选中哪 20 个留存。

## 结构与持久容量

- 四个子节点以连续块追加，节点仅存首个子节点下标 `child00`（等于自身下标即为叶节点）；所有代理只存在于叶节点单向链表（`head` / `next`）中。
- 节点数组长度在整场战斗期间持久保留：初始为 `16`，每当 `filled + 4 >= length` 时在追加四个子节点前翻倍，后续每轮建树沿用扩容后的长度。
- 原生常量：叶容量 `QUADTREE_LEAF_SIZE = 15`（第 16 项触发分裂）、最大深度 `QUADTREE_MAX_DEPTH = 11`、最大近邻数 `MAX_NEIGHBOURS = 20`、可达时间窗口 `DEFAULT_AGENT_TIME_HORIZON = 12 s`。

## 双位置缓冲、包围盒与象限

- `BuildQuadtree` 仅使用上一轮缓冲的 `tree_position` 建树，查询中心与候选真实距离仅使用 `BufferSwitch` 后的 `position`（平面 `y` 对应世界 `z`）。
- 根节点包围盒以首个代理 `tree_position` 初始化，再按输入数组顺序调用 `FPoint.Min/Max`（容差内取第二操作数）扩展。输入为空时不建树。
- 矩形中心按 `min + (max - min) * 0.5` 计算（不可改写为 `(min + max) / 2`，奇数宽度 Q32.32 截断不同）。
- 象限由 `FPoint.op_LessThan(center, tree_position)` 决定（43-raw 容差内落入低半区）：`0 = (低x, 低y)`、`1 = (低x, 高y)`、`2 = (高x, 低y)`、`3 = (高x, 高y)`。

## 插入、分裂与扩容脱落

代理按固定输入顺序插入：各阵营存活能量塔 → 按位置排序的存活碰撞建筑 → 按位置排序的存活拦截装置 → 按[地图目录](../../catalogs/README.md)顺序的地图水晶 → 开战存活机甲（开战激活序） → 战中 `DoAddAgents` 追加的新增单位（`DoRemoveAgents` 保持剩余顺序）。

叶节点插入规则：

1. 若 `count < 15` 或深度已达 `11`，将新代理头插（prepend）至该叶链表并使 `count += 1`。
2. 否则追加四个子节点；**仅当本次追加未触发节点数组翻倍时**，才把首子节点下标写入该叶节点的 `child00`。
3. 从头遍历原叶链表，按象限头插至 `child00 + quadrant`；分裂重分发的元素不计入目标节点 `count`。
4. 将原叶 `count` 归零，深度加一，携新代理进入对应子节点（若因数组翻倍仍保持为叶节点，则再次进入自身）。

当分裂触发数组翻倍时，`child00` 仍指向原叶自身：落入象限 `0` 的代理被重新头插回原叶自身（`next` 指向自身、链头越过而脱离树），其余象限代理被写入紧随该叶之后对应偏移槽位。即使全部代理坐标重合，分裂仍照常沿象限 `0` 发生。

## 最大速度汇总与查询剪枝

- 全部插入完成后自底向上汇总 `max_speed`：叶节点取成员 `published_calculated_speed` 最大值（建筑为 `0`），分支按 `0, 1, 2, 3` 顺序取子树最大值。
- 进入节点先算粗略可达范围：`reachable = max((node.max_speed + query.max_speed) * 12, query.outer_radius) + query.outer_radius`，已收满 20 个近邻时用当前第 20 近邻距离收紧 `distance`。
- 分支节点检验以查询 `position` 为中心、半宽 `distance` 的轴对齐范围是否跨过中心，并按 `0, 1, 2, 3` 固定顺序访问相交子象限；每离开一个子树即用第 20 近邻距离收紧后续分支。
- 叶节点沿 `head -> next` 扫描并按 `candidate.key != query.key`、`main_layer`、`collides_with & layer != 0` 与 `distance_squared(position) < leaf_range_squared` 过滤；`leaf_range_squared` 在进入叶节点时计算一次，扫描同叶期间不得动态收紧；等距候选插在已有等距项之后并截断保留前 20 项。

## 零坐标的首棵树

首个 RVO 边界所有新代理的 `tree_position = (0, 0)` 而 `position` 为真实坐标，且初始节点数组容量为 `16`：

- **至多 15 个代理**：根节点保持为叶节点，直接扫描全部成员。
- **16 至 60 个代理**：沿象限 `0` 至多分层 3 次（未触发翻倍），全部代理位于最深叶节点；查询须在两轴均处于距原点的可达范围内才能抵达该叶节点。
- **超过 60 个代理**：第 4 次分裂翻倍至 `32` 使前 60 个代理脱落，第 8 次翻倍至 `64` 使前 120 个代理脱落，仅最后一次翻倍后插入的代理留在树中。

## 锚点

- 四叉树建树、扩容与查询：`GRPF.RVO.RVOQuadtree.Clear`、`GRPF.RVO.RVOQuadtree.SetBounds`、`GRPF.RVO.RVOQuadtree.GetNodeIndex`、`GRPF.RVO.RVOQuadtree.Insert`、`GRPF.RVO.RVOQuadtree.CalculateSpeeds`、`GRPF.RVO.RVOQuadtree.Query`
- 代理装配顺序与双缓冲切换：`GRPF.RVO.Simulator.BuildQuadtree`、`GRPF.RVO.Simulator.DoAddAgents`、`GRPF.RVO.Simulator.DoRemoveAgents`、`GRPF.RVO.Sampled.Agent.BufferSwitch`、`GRPF.RVO.Sampled.Agent.InsertAgentNeighbour`
- 容差比较与包围盒极值：`FPoint.op_LessThan`、`FPoint.Min`、`FPoint.Max`

## 未确立

- 真正超过 20 个高竞争候选在未观测路径下的截断与排序边界尚未覆盖。
- 非重合点场景触及最大深度 `11` 饱和，以及叶链表分散在多象限时触发数组翻倍向叶后任意槽位分发的行为尚未实测覆盖。
