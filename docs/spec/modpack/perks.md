# Perk 定义、持有与战斗效果

## 范围

本文定义 [ModPack](pack.md) 中 Perk 的静态身份、模板、效果与绑定。获取和结算归[模式](../mode/mode.md)，持久化归 [State](../document/state.md)，战斗输入归 [Layout](../document/layout.md)。示例中的模板名和私有字段不构成引擎内置分类。

## 身份与定义归属

Perk 的唯一键为 `(scope, name)`。`global` 是保留作用域，局部作用域用实体类型名。`owner` 由声明位置推导，`scope: owner` 在具体实体上展开成该实体的名称。例如两座塔继承同一模板，分别获得 `(energy_tower, fortification)` 和 `(research_center, fortification)`。能量塔声明的 `enhanced_range` 则注册为 `(global, enhanced_range)`。

- 编译时拒绝重复键和无法解析的作用域。允许不同单位同名改型，禁止同一单位的科技和改型重名。席位按类型持有时覆盖本方该类型的所有实例。
- 单项引用省略 `scope` 表示 `global`。分组集合始终显式写作用域键。文档不使用 `marksman.elite` 拼接串，不要求调用者提供 `owner`。
- 一个 Perk 可有零到多个效果。战斗直接解析相同的 Perk 身份，无独立的 modifier 身份表。战场技能保留独立身份。装备使用独立的实体目录和身份，与 Perk 共享战斗效果语法。

## 完整字段形态

| 字段 | 语义 |
| --- | --- |
| `template` | 可选模板名，保留在展开结果中。模式可显式分组多个模板 |
| `scope` | 展开后必有的 `global` 或具体类型名。`owner` 要求所在实体可解析 |
| `params` | 仅模板参数声明或实例传参，未引用模板的定义不接受参数 |
| `supply` | 可选基础补给价格，显式零价与未声明有别 |
| `filter` | 只缩小默认作用范围的条件 |
| `mode_data` | 交给模式解释的静态映射，不写入战斗布局 |
| `effects` | 有序战斗效果列表，缺省为空 |

无模板定义直接声明作用域与所需数据。例如独立文件可写为

```yaml
scope: global
effects:
  - {type: stat_modifiers, attack_range_add: 10}
```

## 席位持有

State 和 Layout 的同一席位使用相同的 `perks` 映射。`global` 表示全局，其余键是实体类型名。类型持有对所有匹配实例生效，包括后来加入者。编队、建筑和装置不接受实例级 `perks`。不按地图实例 ID、编队索引或位置寻址。

```yaml
perks:
  energy_tower: [fortification_ii]
  global: [attack_enhancement]
  marksman: [range_enhancement]
  research_center: [fortification]
units:
  - {name: marksman, index: 0, position: {x: 0, y: -100}, equipments: [laser_sights]}
  - {name: marksman, index: 1, position: {x: 40, y: -100}}
```

两支编队共享类型强化，只有第一支穿戴装备。地图固定建筑可声明 [`singleton: true`](unit.md#1-基地能量塔kind-tower)。它限制每席位同类型建筑的数量，不改变作用域语义。

## 装备与穿戴

`rules/entities/equipments/<name>.yaml` 以名称独立注册装备。装备用 `name`，Perk 用 `(scope, name)`，两者允许同名，包括同名的全局 Perk。按引用位置或牌面类型查找，不得跨目录回退。装备可以声明 `supply`、`filter`、`mode_data` 和 `effects`，不要求 Perk 模板。装备数量由库存和穿戴记录逐件表达。

装备的 `supply` 可省略。编译、导出、重载和脚本查询必须保留缺省与显式 `0` 的区别。模式决定价格是否影响发牌资格。显式授予可引用未标价的装备，引用按装备目录解析。

```yaml
# equipments/laser_sights.yaml
supply: 50
filter: {attack_kind: ranged}
effects:
  - {type: stat_modifiers, skill_scope: main, attack_range_add: 20}
---
# equipments/deployment_module.yaml
supply: 0
mode_data: {free_redeploy: true}
```

模式校验库存、槽位额度和转移规则。独立 Layout 校验装备身份、单位穿戴能力与静态过滤条件，不依赖库存或额度。投影逐件过滤无战斗效果的装备，保留其余装备的重复次数和相对次序。战斗装配保留穿戴来源、武器组、同类能力覆盖优先级、EMP 处理、友军光环和同类装备排除规则。装备按穿戴者生效，不能写入 `perks.global` 充当席位强化。

## 战斗效果与模式数据

`effects` 专门声明战斗能力。`mode_data` 由模式解释，承载部署权限、价格修正、额度、收入与欠款、核心血量调整、定时或获取时授予、升级替换和有效期。Perk 和装备可同时声明两者。模式可在授予方的 `mode_data.grants` 中声明触发条件和交付内容，由脚本校验和执行。授予本身不构成战斗效果。基础 `supply` 仍按实体的价格约定声明。战斗不读取 `mode_data`。

| 能力 | 归属与约束 |
| --- | --- |
| 自由重部署 | `mode_data.free_redeploy`。模式在移动前检查持有的 Perk 与已穿戴装备，引擎仍校验空间合法性 |
| 升级折扣 | `mode_data.upgrade_supply`。只参与模式的升级价格计算 |
| RVO 分组 | `type: rvo_team_group` 独立战斗效果，参与开战和中途加入的避让分组。不接受 `deployment_trait` |
| 经验倍率 | 保留 `stat_modifiers.exp_rate`。按战斗事件发生时的科技禁用等状态计算，不在回合结束统一补乘 |
| 侧翼传送和属性条件 | `flank_modifiers.travel_time_rate`、依据编队数量等布局事实判定的战斗属性仍由模拟器消费 |
| Perk 授予的额外武器 | 在 `effects` 内声明 `type: weapon`，沿用武器参数、顺序、挂点及解锁语义。即使内部生成技能槽，编译后的 Perk 仍须保留对应战斗效果。单位自带武器不受此约束 |
| 已声明但不支持的战斗能力 | 显式 `type: deferred`。允许加载定义，保留持有该项的战斗引用。实际需要该能力时模拟器必须明确拒绝并指出来源，禁止静默忽略或降级。未知效果类型仍按格式错误拒绝 |

例如 `jump_drive` 的部署权限与移速加成分别生效。只有自由重部署能力的装备可省略 `effects`。下例的 `deferred` 表示一项独立的未支持能力，不能在 Perk 顶层再设同名标记。

```yaml
perks:
  jump_drive:
    template: technology
    supply: 100
    mode_data: {free_redeploy: true}
    effects:
      - {type: stat_modifiers, move_speed_add: 5}
  experimental_weapon:
    template: technology
    supply: 200
    effects:
      - {type: deferred, reason: unsupported_combat_behavior}
```

**投影判据**：先解析并校验每条持有记录的身份。仅当编译后的 `!perk.effects.is_empty()` 时将该条记录写入 Layout，缺省效果列表等价于空列表。保留原作用域、名称和重复次数，移除空分组。投影无需查询模板、模式数据、额外技能槽或当前是否存在命中过滤条件的对象。纯武器项和显式 `deferred` 项也必须通过该判据。穿戴的装备使用同一判据，库存永不进入 Layout。

## 作用对象与武器分组

Perk 的 `scope` 决定普通属性修正的默认作用对象，不增加 `target` 字段。定义所在文件不参与目标选择。作用范围在编译和战斗装配时解析，Layout 投影仍只检查编译后的效果列表。

| 作用域或效果 | 作用对象 |
| --- | --- |
| 席位持有的 `global` 普通 `stat_modifiers` | 该席位的全部单位，包括侧翼、增援以及战斗中生产、召唤和支援投放的单位。按加入单位自身的类型和条件匹配 |
| 单位类型作用域 | 本方该类型单位，包括战斗中加入的同类型单位 |
| 建筑类型作用域 | 本方该类型建筑。同型建筑共享强化。单例约束只限制数量 |
| `contraption_modifiers` | 本方对应的装置系统。`mine_damage_rate` 修正导弹装置伤害，`shield_energy_rate` 修正护盾装置能量 |
| `flank_modifiers` | 本方侧翼传送系统，`travel_time_rate` 修正传送时间 |

普通全局属性不会自动增强塔、墙、炮塔、装置或战场技能的直接伤害。支援技能投放的单位单独获得本方适用的效果，不从生产者复制穿戴装备。`filter` 与作用域和效果合法对象取交集，不能扩大范围。单位条件按 `domain`、`size`、`attack_kind` 和 `units` 同时匹配。系统级效果直接指定能力，禁止 `filter.non_unit`。作用域与效果不兼容时编译拒绝，合法过滤条件在某局没有命中对象时仍保留该 Perk。

```yaml
# 两个独立的全局 Perk 定义节选
template: officer
supply: 0
effects:
  - {type: flank_modifiers, travel_time_rate: -0.5}
---
template: officer
effects:
  - {type: contraption_modifiers, shield_energy_rate: 0.4}
```

对武器属性，`skill_scope` 进一步选择武器的属性修正组，与武器的槽位顺序无关。Perk 默认作用于 `main` 组，额外武器也可归入该组。`extra` 只选额外组，`all_skills` 包含 `main`、`extra` 和 `isolated`。普通装备原有的 `main` 加 `extra` 范围独立保留。编译后的效果须能确定适用组，战斗端不根据模式模板名推断。例如 `enhanced_range` 显式覆盖全部组，`attack_enhancement` 使用默认组。

## 模板与参数展开

单位和建筑在自身的 `perks` 映射中声明定义。独立军官可在 `rules/entities/perks/<name>.yaml` 声明。`supply` 是顶层基础价格，缺省与显式零价不同。是否可买、能否入池和实际费用由模式决定，不能仅凭出现 `supply` 推断。

`params` 只用于编译期类型化展开，缺参、未知参数和类型错误均拒绝。`filter` 和 `effects` 描述引擎消费的效果。`mode_data` 是交给 Starlark 校验的静态数据，模板默认值与定义的 `mode_data` 递归合并。脚本可观察的模板身份和静态数据在规则导出、重新加载和指纹计算中保持一致。

源文件显式引用不存在的模板时拒绝。展开后的 Perk 保留所用的 `template` 名称，移除编译期 `params`。导出的规则树不含模板定义表，重载时直接读取展开结果，不再次展开。地图和建筑自身的模板仍按[单层模板规则](pack.md)处理。

以下为独立模板文件的内容，建筑模板可实例化 Perk 模板。无需 `perk_series` 或多级模板继承。

```yaml
# perks/templates/tower_skill.yaml
scope: global
mode_data: {duration: round}
---
# perks/templates/tower_upgrade.yaml
scope: owner
params:
  max_life_add: integer
  loss_buff: buff
  duration: seconds
effects:
  - {type: stat_modifiers, max_life_add: {param: max_life_add}}
  - {type: destroyed_buff, name: {param: loss_buff}, duration: {param: duration}}
```

### 单位与独立军官

```yaml
# units/marksman.yaml
perks:
  range_enhancement:
    template: technology
    supply: 300
    effects:
      - {type: stat_modifiers, attack_range_add: 40}
  extended_range:
    template: variant
    supply: 50
    effects:
      - {type: stat_modifiers, max_life_rate: -0.2, damage_rate: -0.2, attack_range_add: 30}
  elite:
    template: variant
    supply: 0
    mode_data: {shop_unit_level: 2}
---
# perks/supply_enhancement.yaml
template: officer
supply: 100
mode_data: {round_supply: 50}
```

## 规范形式

源文件使用名称映射。同一作用域内名称唯一。先展开实体模板，再在具体实体上解析 Perk 模板、参数和 `owner`。编译后的单项以 `(scope, name)` 查询，保留模板名称或缺省状态。分组和名称按字典序输出，重复项逐次保留。穿戴列表和效果列表均保序。

## 排除字段

不设独立 modifier 身份、`tags`、`perk_series`、顶层 `deferred`、额外武器旁路或重复的业务类别。获取历史、剩余时长和模式运行态不属于静态定义。

## 待决问题

无。
