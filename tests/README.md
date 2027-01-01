# 测试夹具（Test Fixtures）

本目录是三层测试治理体系中的**端到端（E2E）场景层**（单元测试与集成测试规范见 [`AGENTS.md`](../AGENTS.md#testing) 与 [`crates/README.md`](../crates/README.md#testing)），当前阶段仅维护独立 `packs/mechabellum` 规则包（无 overlay）下由真实游戏录制的回归战斗夹具（[fight.md](../docs/spec/document/fight.md)）及少量布局探针，按来源与归属分为三大桶：

| 目录 | 存放内容 |
| --- | --- |
| `units/<unit>/` | 各可部署单位的[标准 6 布局](#标准单位布局)（`<layout>-<seed>.yaml`）及历史单位对战样本（`vs-*.yaml`） |
| `mechanics/<domain>/` | 按稳定机制域归类的定向机制验证样本（`battle_skills`、`buffs`、`constructions`、`contraptions`、`control`、`damage`、`modifiers`、`movement`、`settlement`、`shields`、`summons`、`targeting`、`terrain`、`towers`、`weapons`） |
| [`corpus/`](corpus/README.md) | 从真实对局回放语料提取并钉住的回归回合（`<id>-r<n>.yaml`） |

## 准入规则

- **单一归属、禁止复制**：每份夹具按来源唯一存放，不得在多处拷贝或链接同一场战斗。CI 递归验证 `tests/` 下全部 `.yaml` 文件。
- **必须来自实机**：钉住的战斗文档必须为 `source: game`（录制自 [`packs/mechabellum/pack.yaml`](../packs/mechabellum/pack.yaml) 所声明 `compat_build` 对应的真机），不得写入模拟器生成的哈希；`game_build` 字段保持省略（随加载规则包的 `compat_build` 生效）。
- **只存复现输入与结果，不提交录制**：仓库仅保留 `.yaml` 夹具及断言（`asserts`），MCFR 录制文件留在本地 `work/`，永不提交。
- **Crate 单测不得读取本目录**：本目录专供 `mechcore verify` 与 CI 回归消费；各 crate 的合成软件契约夹具应放在各自 crate 下的 `tests/fixtures/`（见 [crates/README.md](../crates/README.md#what-a-test-reads)）。
- **文件头注释**：每份夹具顶部注释简述该样本验证的现象、对照基线与实机结论；机制规则正文统一沉淀在外部 `mechtools` 知识库中，不写在本目录 README 中。

## 验证与对齐命令

- **离线回归验证**：
  - 定向校验（日常开发与局部重构）：`scripts/check/check-scripts.sh 'tests/units/<unit>/*.yaml' 'tests/mechanics/<domain>/*.yaml'`（按路径/glob 过滤，或直接 `mechcore --pack ./packs/mechabellum verify <file>`）；
  - 全量回归（CI 同款，重大重构/版本对齐时本地运行）：`scripts/check/check-scripts.sh`（无参数时并行校验 `tests/` 下全部 `.yaml`）。
- **实机录制与批量对齐**：使用外部 `mechtools` 仓库提供的 `mechtools` CLI（`capture-and-align` skill）：
  ```sh
  mechtools capture <layout> --to mcfr /tmp/mechcore/<name>.mcfr --seed <seed>
  mechcore convert /tmp/mechcore/<name>.mcfr --to fight tests/<bucket>/<name>.yaml
  ```
  版本升级批量重录与审核执行 `mechtools fixtures plan --all` → `fixtures run --all --level 0` → `fixtures review` → `fixtures apply --approved`。

## 标准单位布局

单位在 1 级、第 1 回合、无科技/军官/装备下需通过以下 6 组标准布局（种子 `4242` 与 `1787720817`），且战斗在任一能量塔倒塌前结束（避免混入倒塔减益）；自身与对手相同的格子不重复录制：

| 布局 | 验证内容 |
| --- | --- |
| `m1-mirror` | 同单位镜像对位（相距 200 m）：编队、接敌、首击、伤害与阵亡 |
| `m2-rhino` | 对阵单个大型地面目标 |
| `m3-crawler` | 对阵地面集群目标 |
| `m4-wasp` / `m4-marksman` | 空地关系（地面单位对阵 Wasp，空中单位对阵 Marksman） |
| `m5-rotated` | 旋转编队与侧向目标 |
| `m6-formations` | 双编队对阵 Crawler 集群与 Marksman |

关于实机录制读法、旁路探针通道（`--probe` 与 `mechtools probe query`）及机制研究/证人（witness）核验方法，见外部 `mechtools` 仓库的 `capture-and-align` skill。
