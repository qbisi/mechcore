# 规则包目录（Packs）

本目录存放符合 [ModPack v2 规范](../docs/spec/modpack/pack.md) 的静态规则包：

| 目录 | 定位 | 说明 |
| --- | --- | --- |
| `reference/` | 过渡期合成参考包（逐步退场） | 早期最小原创 `ModPack` v2 原型包（零 ID）。新编写或重构的 crate 单元测试应使用纯内存最小构造器，不再新增对 `packs/reference/` 的依赖（见 [`crates/README.md`](../crates/README.md#testing)） |
| `mechabellum/` | Mechabellum 对齐规则包（当前主验证包） | 对应 [`GAME_VERSION`](../GAME_VERSION) 的完整 1v1 规则包，包含 `pack.json`（`schema_version: 2`）、`rules/`（世界常量、单位/建筑/装置、战术项、地图与模式）、`compat/`（`native_ids.json` 与 `aliases.json`）及 `assets/`（`manifest.json` 与 `i18n/`），与根目录 [`tests/`](../tests/README.md) 的 E2E 夹具配套 |

## 校验

从仓库根目录运行文档与规则包结构校验：

```sh
python3 scripts/check/check-docs.py
```

`scripts/check/check-docs.py` 自动校验 `packs/reference/` 与 `packs/mechabellum/` 的 `ModPack` v2 清单、`rules/` 目录契约、`compat/` 约束与 `assets/` 本地化清单，并确认 `packs/mechabellum/pack.json` 与 `GAME_VERSION` 保持一致。
