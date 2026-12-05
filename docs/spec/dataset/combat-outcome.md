# 战果预测数据集构造规范（Combat Outcome Dataset）

## 范围

本规范定义单回合战果预测与共享物理骨干模型的离线数据集构造契约，涵盖：

- 跨版本单边布局资产池（`rosters/`）的源对局筛选、防泄漏切分、主力单位聚类与真实对局索引；
- 绑定战果数据类型版本 `outcome_<version>` 的离线演算产物目录（`real/`、`cross/`、`mutations/`）与 `catalog.json` 快照契约；
- 交叉配对抽样、5 类程序化单步主题变异算子与最小物理探针的生成规则；
- 统一 `JSONL.zst` 落盘记录信封格式、Git 与磁盘落盘边界以及离线数据审计不变量。

与兄弟契约的分工：

- [`../model/combat-outcome.md`](../model/combat-outcome.md)：定义消费本数据集的模型输入编码、网络架构、输出头、损失函数、评测指标与推理导出契约（模型训练期严格只读 `catalog.json` 与本规范产出的 `JSONL.zst`，完全脱离 `mechcore` 二进制与仓库 `config/`）；
- [`../document/fight.md`](../document/fight.md)：定义 `expanded` 展开形态战斗文档结构（含随机圆技能 `sub_effects` 与实体级展开 `outcome`）；
- [`../document/layout.md`](../document/layout.md)：定义纯起始战斗布局、10m 网格奇偶、侧翼旋转与部署合法性规则；
- [`../mechcore/rpc.md`](../mechcore/rpc.md#catalog请求)：定义纯战斗静态目录 `catalog.json` 的导出格式。

明确边界：

- 本规范只面向单回合战斗结果（`layout -> expanded fight`）的离线数据构造，不涵盖跨回合经济状态转移（`state` / `action`）或完整对局轨迹（MCFR）数据集；
- 离线数据构造脚手架在**生产阶段**调用 `mechcore` 完成校验与战斗演算，并读取 [`config/unit_prices.yaml`](../../../config/unit_prices.yaml) 用于单边主力聚类；数据集落盘并通过审计后，下游特征编码、训练与离线评测脚本不依赖 `mechcore` 二进制或 `config/`。

---

## 仓库与磁盘落盘边界

- **Git 追踪内容**：仅追踪契约文档（`docs/spec/dataset/`、`docs/spec/model/`）与程序化脚手架脚本（`scripts/models/`），绝不将任何数据集、聚类产物、原始仿真样本或模型权重纳入 Git。
- **本地磁盘目录（非 Git）**：默认落盘于 `work/datasets/`（脚手架均支持 `--root` 指向外部大容量存储），严格划分为**跨版本布局资产层**与**战果数据类型版本绑定层**：

```text
work/datasets/
├── rosters/                               # 【跨版本共享资产】不绑定具体游戏版本
│   ├── manifest.json                      # 源语料清单、min_elo 阈值、各 split 场数与聚类摘要
│   ├── splits.json                        # match_id -> train|val|test（全局零泄漏切分真源）
│   └── <train|val|test>/
│       ├── rosters.jsonl                  # 去重后的单边 layout 资产（含 cluster_key、r1_fingerprint）
│       ├── clusters.json                  # 按 (round, cluster_key) 分组索引
│       └── real_pairs.jsonl               # 真实发生的两两对局索引（支持跨版本重演）
│
└── outcome_<version>/                     # 【版本绑定产物】datatype=outcome，对应战果模型数据集
    ├── manifest.json                      # datatype=outcome、datatype_version、game_build、catalog_sha256、rosters_sha256 与各桶统计
    ├── catalog.json                       # `mechcore rpc catalog` 导出的纯战斗静态目录快照
    ├── skipped.jsonl                      # 跨版本重演或变异中被新版本规则拒绝的布局记录
    ├── audit_report.json                  # 离线零泄漏、覆盖率与抽样 verify 审计结果
    ├── real/<train|val|test>/fights.jsonl.zst
    ├── cross/<train|val|test>/fights.jsonl.zst
    └── mutations/
        ├── <train|val>/
        │   ├── spatial.jsonl.zst          # 站位主题变异
        │   ├── unit.jsonl.zst             # 单位主题变异
        │   ├── tech_equip.jsonl.zst       # 科技与装备主题变异
        │   ├── device_struct.jsonl.zst    # 装置与建筑主题变异
        │   └── battle_skill.jsonl.zst     # 战场技能与信标主题变异
        └── test/
            ├── spatial.jsonl.zst
            ├── unit.jsonl.zst
            ├── tech_equip.jsonl.zst
            ├── device_struct.jsonl.zst
            ├── battle_skill.jsonl.zst
            └── probes.jsonl.zst           # 程序化最小物理探针
```

其中目录前缀 `outcome` 标识本数据集的 `datatype`（即专门服务于战果预测模型的数据集，以区分未来服务于策略、状态转移等其他模型的数据集）；`<version>` 由数据信封/展开格式版本与目标游戏构建共同确定，具体绑定的 `game_build`（源自 `GAME_VERSION`）与 `catalog_sha256` 写入 `outcome_<version>/manifest.json`。当游戏版本升级时，跨版本 `rosters/` 可直接在新构建下重跑演算，保持 `train / val / test` 划界与对局索引一致，便于跨版本对比与增量微调。

---

## 源对局筛选与零泄漏切分

### 1. 源对局准入筛选

- **地图筛选**：仅要求 `map_id` 为 1v1 地图（纳入所有完整有效 1v1 对局）；
- **段位截断**：默认要求对局**双方 `elo_score > 1600`**；`elo_score` 仅用于准入过滤，**不作为后续交叉配对的分桶键**。仅当某阶段真实回合池数量不足时，通过可配置参数放宽最低门槛。

### 2. 源头零泄漏切分原则

切分必须先于一切单边提取、交叉配对与阵容变异执行，遵循三条铁律：

1. **按 `match_id` 整局隔离**：切分原子是整场历史对局 `match_id`（优先按时间/赛事顺序留出较新赛事作为验证与测试，默认比例约为 `train 80% / val 10% / test 10%`），绝不按单个回合或单场战斗随机切分；
2. **第 1 回合（R1）模板指纹归组**：R1 存在大量完全相同的标准开局站位模板。切分前对规范化后的 R1 单边阵容（兵种、局部坐标、旋转、军官）计算指纹，将同一指纹簇对应的对局尽量归入同一 `split`，并在审计阶段硬检查 R1 模板不跨集泄漏；
3. **单池闭环生成**：单边阵容聚类（`rosters/<split>/`）、交叉配对（`cross/<split>/`）、主题变异（`mutations/<split>/`）、多 `seed` 采样以及训练期 4× 对称增广，**全部仅在各自 `split` 内部独立执行**。测试集中的任何交叉配对局或变异局，其蓝红双方基础阵容均来自训练期从未见过的比赛。

---

## 跨版本单边池与主力单位聚类（`rosters/`）

### 1. 单边布局记录与真实对局标注

从已切分的每场历史对局的每一战斗回合投影出标准 `layout`，拆出蓝方与红方两份规范化单边 `Side` 布局写入 `rosters/<split>/rosters.jsonl`（赋予稳定 `roster_id`，保留来源 `match_id`、`round`、计算所得 `cluster_key` 及 `r1_fingerprint`），同时在 `rosters/<split>/real_pairs.jsonl` 中登记真实发生的两两对局：

- `pair_id`：跨版本稳定的真实对局标识；
- `match_id`、`round`、`seed`：原局溯源与原始战斗种子；
- `blue_roster_id`、`red_roster_id`：指向同 `split` 内 `rosters.jsonl` 的单边资产 ID。

### 2. 前二主力单位聚类规则

同一 `round` 下各阵营的经济总量接近，单边聚类不再额外按经济或段位细分，而是按**核心兵种流派**聚类：

1. 排除所有 `name == "crawler"` 的编队；
2. 对场上剩余每支编队按静态费用加权公式计算投入值：
   $$\text{price} = \text{base} \times \frac{1 + \text{level}}{2}$$
   其中 `base` 为该兵种在 [`config/unit_prices.yaml`](../../../config/unit_prices.yaml) 中的基础商店价格，`level` 为编队当前等级（缺省为 `1`）；
3. 按兵种汇总同兵种所有编队的 `price` 总和并降序排列（总和相等时按兵种名字典序打破平局），取前二名兵种组成无序聚类键 `cluster_key`（例如 `["arclight", "marksman"]`；若场上仅存 1 种非爬虫兵种则记单元素，全爬虫阵容记 `["crawler_only"]`）；
4. 按 `(round, cluster_key)` 汇总写入 `rosters/<split>/clusters.json`。

---

## 版本绑定演算与三类战果数据构造（`outcome_<version>/`）

开始某 `outcome_<version>` 的数据构造前，先执行 `mechcore rpc catalog` 固化 `catalog.json`；批量仿真演算优先通过常驻多并发 **`mechcore rpc --parallel`** 调用 `simulate`（开启完整展开 `outcome`）直接并发求值，避免逐局拉起 `convert` 子进程与重复加载静态配置表的开销（单份文档校验仍等价于 `mechcore convert --to fight --expanded`，离线审计随机抽检导出 YAML 后经 `mechcore verify` 验证）。

**随机性与展开不变式**：
- `orbital_bombardment` 与 `lightning_storm` 的子打击落点来自团队流 `(round + team) * 4444`，完全不依赖 `system_seed`；因此固定同一份 `layout`（含展开后的 `sub_effects`）改变 `system_seed` 采样多场战斗物理完全自洽；
- 将原蓝方单边阵容组装到红方槽位时，`team` 发生改变，必须基于组装后的新 `layout` 重新展开 `sub_effects`（由 `simulate` 或 `convert --to fight --expanded` 重新演算生成），严禁拼接旧展开的 `sub_effects`。

### 1. 原始对局（`real/`）

按 `rosters/<split>/real_pairs.jsonl` 组装蓝红单边布局并以原局 `round` 与 `seed` 演算，落盘至 `real/<split>/fights.jsonl.zst`。新版本下若因规则变更导致少数旧局被拒绝，记入 `skipped.jsonl` 而不中断流程。

### 2. 交叉对战（`cross/`）

在同 `(split, round)` 下，基于 `rosters/<split>/clusters.json` 执行两两自由配对，用于放大样本规模并打破人类实时互针对带来的特征共线性：

- **流派均衡抽样**：约 **70% 跨簇配对**（按簇规模平方根 $\sqrt{|C|}$ 平滑抽样选取两个不同 `cluster_key`，抑制热门流派垄断配对名额）+ **30% 同簇内战**（同主力流派内抽取不同 `match_id` 的单边阵容，强化同构阵型下的站位与科技细节学习）；
- **单边复用上限（Degree Cap）**：对每份未经变异的原始单边阵容施加复用上限，防止模型背诵固定单边强弱分；扩量时可对部分参与交叉的单边预先施加 1–2 步轻度自由变异，补足长尾兵种与冷门科技曝光；
- **回合分层平权**：抽样配额按 `R1` / `R2–R4` / `R5–R8` / `R9+` 四段划分并保持适度平衡，单位主题中的增援与兵种抽样也按此四阶段节奏对应分割，避免数据过度集中于前期小盘面。

### 3. 主题变异与反事实对照组（`mutations/`）

从同 `split` 的 `real/` 与 `cross/` 中按上述 `R1 / R2–R4 / R5–R8 / R9+` 四段平衡抽取基准盘面 $L_0$，**固定敌方阵容不动，仅对己方执行程序化单步合法变异**，生成共享同一 `group_id` 的反事实对照组 $\{L_0, L_1, \dots, L_m\}$，用于训练期增量/排序监督与测试期分算子变异泛化评测。

所有算子在 Python 脚手架中基于 `catalog.json`（单位/建筑/装置 `footprint`、10m 网格奇偶约束、主区/侧翼/护盾部署边界、技能塔距约束、合法科技表）与 2D AABB 占据检测程序化生成，冲突时有限次重试或自动降级，最终由 `mechcore` 裁决合法性。按 **5 个独立主题文件** 落盘：

| 主题文件 | 覆盖算子与硬约束 |
| --- | --- |
| `spatial.jsonl.zst` | **站位主题**：以合法 10m 网格平移 `shift` 为主体；**显著降低 `rotate`、`travelling`（侧翼进出）与 `swap`（单位换位）的出现频率**。 |
| `unit.jsonl.zst` | **单位主题**：按逆频率加权在空位 `add_unit`（补足长尾兵种）、同档位与 footprint 兼容的 `swap_unit`、中后期 `drop_unit`、以及 `level ± 1` 调整。 |
| `tech_equip.jsonl.zst` | **科技与装备主题**：对场上已有兵种随机开启或关闭 1 项合法科技（上限 4 项）；**对单位装备严格仅做移除变异（`remove_equipment`），不做新增装备变异**。 |
| `device_struct.jsonl.zst` | **装置与建筑主题**：增/删/移 `shield`、`interceptor`、`missile`、`defensive_wall` 与炮台（对手含 `missile` 时适度提权反导/护盾，新增 `missile` 优先布设在敌方前锋路径上以覆盖多种命中状态与目标类型）。 |
| `battle_skill.jsonl.zst` | **战场技能与信标主题**：增/删/平移打击、召唤与油田技能——重点构造“落点瞄准敌方核心编队”与“平移放空”对照（直接检验模型无手工暴露先验时的技能致死预判能力），以及 `mobile_beacon` 路径变异。 |

**测试集最小物理探针（`mutations/test/probes.jsonl.zst`）**：
程序化生成一组单队/少队控制变量探针，专用于每轮训练后的物理单调性回归检查，覆盖：① 打击类技能压头 vs 偏移放空致死判断；② 前排肉盾与后排输出互换位置；③ 哨兵导弹遭遇反导拦截器 / 能量护盾 / 无遮挡命中；④ 黑客转化高价值单成员单位（如犀牛）的净分反转。

### 4. 多种子与同组共享种子（CRN）采样协议

每份布局的仿真种子数 $M$ 为脚手架显式可配参数，用以压低战内微随机与破塔分叉带来的单种子标签噪声：

- **全量多种子基线（默认 $M = 8$）**：`real/`、`cross/`、`mutations/` 与 `probes` 全数据集默认均按 **$M = 8$** 个不同 `system_seed` 独立演算，在直接压低净血差与胜率监督方差的同时，直接为单程网络的条件存活低秩协方差头提供充足的条件分支内经验样本协方差 $S_{\text{emp}}^{(s)}$（同分支内 $M' \ge 2$ 条轨迹）；后续面向百万级超大盘面扩量时，可按需下调普通局（`real/`、`cross/`）的 $M$，但反事实对照组与物理探针仍须维持 $M \ge 4$；
- **反事实同组共享种子（Common Random Numbers, CRN）**：同一 `group_id` 下的基准盘面 $L_0$ 与全部变体 $\{L_1, \dots, L_m\}$ **必须严格共享完全相同的 $M$ 个 `system_seed` 序列**，通过同种子消元抑制微随机抖动，降低组内因果增量 $\Delta \bar{D}$ 与排序方向的随机翻转误差；
- **落盘形态**：同布局或同反事实组的每条种子轨迹以相同 `group_id`（与相同的 `layout_hash`）独立落盘，使 DataLoader 能在批内按布局实时聚合期望均值与条件分支无偏样本协方差。

---

## 落盘记录格式（`JSONL.zst` 信封）

所有战果数据集文件统一采用 zstd 压缩的 JSON Lines 格式（`.jsonl.zst`），每行一条自包含 JSON 信封对象：

```json
{
  "sample_id": "mut_skill_000142_v1",
  "split": "train",
  "category": "mutation",
  "theme": "battle_skill",
  "group_id": "cf_train_000142",
  "variant_role": "mutant",
  "parent_sample_id": "cross_train_001920",
  "mutation_op": {
    "type": "shift_skill",
    "side": "blue",
    "skill": "orbital_bombardment",
    "dx": 0,
    "dy": -60
  },
  "source_matches": ["match_a", "match_b"],
  "fight": {
    "kind": "fight",
    "source": "simulator",
    "seed": 4242,
    "round": 4,
    "blue": {},
    "red": {},
    "outcome": {},
    "ticks": 640
  }
}
```

| 字段 | 要求 | 说明 |
| --- | --- | --- |
| `sample_id` | 必填字符串 | 本 `outcome_<version>` 内全局唯一的样本 ID。 |
| `split` | 必填枚举 | `train` \| `val` \| `test`。 |
| `category` | 必填枚举 | `real` \| `cross` \| `mutation` \| `probe`。 |
| `theme` | 可选枚举 | `category == "mutation"` 时必填：`spatial` \| `unit` \| `tech_equip` \| `device_struct` \| `battle_skill`；其余为 `null`。 |
| `group_id` | 可选字符串 | 反事实对照组或同布局多种子组标识；基准局与变体共享同一 `group_id`。 |
| `variant_role` | 可选枚举 | `base`（基准盘面）\| `mutant`（单步变异体）\| `probe`；无组关系时为 `null`。 |
| `parent_sample_id` | 可选字符串 | 变异体所源自的基准 `sample_id`（`real` 或 `cross` 中对应记录）。 |
| `mutation_op` | 可选对象 | 变异体执行的程序化算子与参数摘要，用于分算子诊断与复现。 |
| `source_matches` | 必填字符串数组 | 构成该局蓝红阵容的全部上游历史 `match_id`（`probe` 可为空数组），用于离线防泄漏硬审计。 |
| `fight` | 必填对象 | 与 [`fight.md`](../document/fight.md) 展开形态 1:1 严格无损等价的 JSON 对象（包含展开后的 `sub_effects` 与展开 `outcome`）。 |

---

## 离线数据审计契约

每轮数据构造完成后，脚手架必须运行离线审计并输出 `outcome_<version>/audit_report.json`，全部满足下列 5 项硬断言方可视为可训练数据集：

1. **零 `match_id` 跨集泄漏**：`train`、`val`、`test` 三池中全部记录的 `source_matches` 集合两两交集为空；
2. **零 R1 开局指纹跨集泄漏**：三池的 `r1_fingerprint` 集合（针对 `round == 1` 的原始及衍生样本）两两交集为空；
3. **单边复用度受控**：`cross/` 中任何原始 `roster_id` 的出现次数不超过配置上限；
4. **版本与目录校验和闭合**：`manifest.json` 记录的 `game_build`、`catalog_sha256`、`rosters_sha256` 与目录内实际文件哈希一致，且所有被规则拒绝的样本均明确落账于 `skipped.jsonl`；
5. **随机真值抽检**：随机抽取不少于 50 条记录，将其 `fight` 字段导出为 YAML 后通过 `mechcore verify`（验证过程仅属数据构造验收，不进入训练期）。

---

## 待决问题

1. **跨版本变异配方是否独立沉淀**：目前仅跨版本持久化 `rosters/`（单边布局、聚类与真实对局索引），交叉配对与主题变异由确定性 RNG 种子在每个 `outcome_<version>` 下重算；是否需要进一步把跨版本的 `cross_pairs.jsonl` / `mutation_recipes.jsonl` 配方表也沉淀在 `rosters/` 下以保证新版本与旧版本拥有完全一致的对照组编号。
2. **各阶段默认配额与逆频系数**：Phase 0（`real / cross / mutations` 及 5 主题内部配比）之外，后续 Phase 1/2 扩量时各主题与长尾兵种逆频权重的自动均衡策略待首批训练与分主题诊断结果出炉后定稿。
