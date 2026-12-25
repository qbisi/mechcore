# 规则包目录（Packs）

本目录存放符合 [ModPack 规范](../docs/spec/document/pack.md) 的静态规则包：

| 目录 | 定位 | 说明 |
| --- | --- | --- |
| `reference/` | 合成参考规则包（开源脱敏） | 最小完备的原创原型规则包，不含任何特定商业游戏实体名称或平衡数值，供核心 crate 单元测试、集成示例与 Mod 模板使用 |
| `mechabellum/` | Mechabellum 对齐规则包 | 对应 [`GAME_VERSION`](../GAME_VERSION) 的完整 1v1 游戏静态规则包，由 `mct pack catalog` 从本地反编译导出生成，含 `pack.json`、`data/`（8 个分片）、`compat/`（`aliases.json`、`retired.json`）与 `behaviors/`（`behaviors_v1` 声明式战斗状态机） |

## 校验与重新生成

重新生成或校验 `packs/mechabellum/data/` 分片及 `pack.json`（使用外部 `mechtools` 提供的 `mct` CLI）：

```sh
mct pack catalog --check
```

`scripts/check/check-docs.py` 自动校验 `packs/mechabellum/` 与 `packs/reference/` 的清单与分片结构完整，并确认 `packs/mechabellum/pack.json` 与 `packs/mechabellum/data/meta.json` 与 `GAME_VERSION` 保持一致。
