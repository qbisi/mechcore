# 规则包目录（Packs）

本目录存放符合 [ModPack v2 规范](../docs/spec/modpack/pack.md) 的静态规则包：

| 目录 | 定位 | 说明 |
| --- | --- | --- |
| `mechabellum/` | Mechabellum 对齐规则包（当前主验证包） | 对应 [`GAME_VERSION`](../GAME_VERSION) 的完整 1v1 规则包，包含 `pack.yaml`（`schema_version: 2`）、`rules/`（受限 YAML 1.2 世界常量、单位/建筑/装置、战术与地图，及 `.fsm` 行为模板）、根级 `modes/`（`mode.star` 入口、同目录脚本与模式 YAML）、`compat/`（`native_ids.yaml` 与 `aliases.yaml`）及 `assets/`（`manifest.yaml` 与 `i18n/`），与根目录 [`tests/`](../tests/README.md) 的 E2E 夹具配套 |

> 核心 crate 的单元测试与边界集成测试不再依赖磁盘规则包，而是直接使用 `mechcore-modpack/test-support` 的纯内存零包构造器（见 [`crates/README.md`](../crates/README.md#testing)）。

行为源文件位于 `rules/behaviors/<slug>.fsm`。实体引用模板，语法和规范 JSON 见 [FSM 契约](../docs/spec/modpack/fsm.md)。

## 校验

从仓库根目录运行文档与规则包结构校验：

```sh
python3 scripts/check/check-docs.py
```

`scripts/check/check-docs.py` 自动校验 `packs/mechabellum/` 的 `ModPack` v2 清单、`rules/` 目录契约、`compat/` 约束与 `assets/` 本地化清单，并确认 `packs/mechabellum/pack.yaml` 与 `GAME_VERSION` 保持一致。
