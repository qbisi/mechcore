# 规则包目录（Packs）

本目录存放符合 [ModPack v2 规范](../docs/spec/modpack/pack.md) 的静态规则包：

| 目录 | 定位 | 说明 |
| --- | --- | --- |
| `reference/` | 合成参考规则包（开源脱敏、零 ID） | 最小完备的原创 `ModPack` v2 原型规则包，不含任何商业实体名、数值或 `compat/` 数字 ID 映射（由编译器按 slug 字典序确定性合成序号），供核心 crate 单元测试、集成示例与 Mod 模板使用 |
| `mechabellum/` | Mechabellum 对齐规则包 | 对应 [`GAME_VERSION`](../GAME_VERSION) 的完整 1v1 规则包，包含 `pack.json`（`schema_version: 2`）、`rules/`（世界常量、单位/建筑/装置、战术项、地图、模式与 `behaviors_v2` 模板）、`compat/`（`native_ids.json` 与 `aliases.json`）及 `assets/`（`manifest.json` 与 `i18n/`） |

## 校验

从仓库根目录运行文档与规则包结构校验：

```sh
python3 scripts/check/check-docs.py
```

`scripts/check/check-docs.py` 自动校验 `packs/reference/` 与 `packs/mechabellum/` 的 `ModPack` v2 清单、`rules/` 目录契约、`compat/` 约束与 `assets/` 本地化清单，并确认 `packs/mechabellum/pack.json` 与 `GAME_VERSION` 保持一致。
