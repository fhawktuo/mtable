# M1 接口合同 v1（2026-12-10）

前后端都以本文为准；**改合同先改本文**。这是[业务说明书 §4](业务说明书.md) 在 M1「能用」范围内的细化：
建库建表、字段增删改、记录增删改查（筛选 / 排序 / 游标分页）。视图只做默认网格视图的配置读写。

## 第 1 批增补（2026-12-23）

| 字段类型 | options | 记录值 | 筛选算子 |
|---|---|---|---|
| `collaborator` 成员 | `{"multiple":false}`，可改多选 | 用户 UUID 数组，空值读作 `[]` | `contains`、`not_contains`、`is_empty`、`is_not_empty` |
| `createdBy` 创建人 | 无 | 记录创建者 UUID 或 null | `eq`、`neq`、`is_empty`、`is_not_empty` |
| `updatedBy` 修改人 | 无 | 最近修改者 UUID 或 null | 同创建人 |

三类字段均不可作为主字段、唯一列、排序键或公开表单输入。创建人和修改人只读，直接读取记录元数据，新增字段无需回填旧记录。成员 ID 按首次出现的顺序去重，单选至多一人，多选至多 100 人。新增的 ID 必须属于当前空间的活跃成员，已离开者可保留或移除。切换为单选前要清理多值记录。导入导出用逗号分隔的 ID，界面按 ID 显示名称。按成员分组时一条记录可进入多组，点击分组按该成员 ID 下钻。

`GET /api/v1/members/candidates` 返回 `{"items":[{"id":"…","name":"…"}],"more":false}`。可传 `q` 搜姓名，`ids` 传逗号分隔的至多 100 个 UUID，`offset` 从 0 开始，`limit` 默认 30、最多 100。

成员的 `contains` 和创建人、修改人的 `eq`、`neq` 接受精确对象 `{"token":"currentUser"}`。普通成员筛选的值为 UUID 数组，系统成员筛选用单个 UUID。视图保存原始条件，每次查询使用请求身份，缺少身份时拒绝。游标不可跨账号、表、筛选条件或权限版本复用。角色策略见 [M4 §3](API-M4.md#3-数据权限)。

## 第 2 批增补（2026-12-24）

### 数字显示格式（F1）

数字字段 options 在 `precision` 之外增加三个可选键，**只管怎么显示，存储、输入、排序、公式、统计和机器导出始终是原值**：

| 键 | 取值 | 规则 |
|---|---|---|
| `format` | `number`（默认）/ `currency` / `percent` / `progress` / `rating` | 缺省与 `number` 等价 |
| `symbol` | 字符串 | 仅 `currency` 可带；非空、≤12 个 Unicode 标量、无控制字符，首尾空白会被去掉；缺省 `¥` |
| `max` | 数字 | 仅 `progress` / `rating` 可带；进度为正有限数（缺省 1），评分为 1..=10 的整数（缺省 5） |

- 序列化只输出非默认键：普通数字仍只有 `precision`（旧 `{"precision":0}` 往返不变），货币输出 `format + symbol`，百分比只多 `format`，进度 / 评分输出 `format + max`。
- 格式与参数不匹配（百分比带 `symbol`、货币带 `max` 等）、非法上限、过长符号 → 400 `VALIDATION_FAILED`，`details.field` 为 `options.symbol` / `options.max`。值为 `null` 的键等于没带。
- 数字字段的 PATCH 对 options **逐键合并**：只发 `{"precision":0}` 会保留格式，`{}` 等于不改；`format` 变化时清掉与新格式不相关的 `symbol` / `max`（本次显式带了则按上面的规则校验）。其它类型的 options 仍是整体替换。
- 显示形态：货币 `¥20.00` / `-¥1.50`；百分比按 `precision` 显示 ×100 加 `%`（0.125 @1 位 → `12.5%`）；进度 `value/max` 的百分数去末尾 0（1.2 @满值 1 → `120%`，图形截断到满格）；评分 `3/5`。列底与分组统计里 sum / avg / min / max 继承列的单位，计数类保持整数。

### 公式 / 汇总 / 条件汇总的显示配置

公式（`resultType` 为 `number`）、汇总和条件汇总（`agg` 为 `sum` / `avg` / `min` / `max`）的 options 可带可选的 `display`：

```json
"display": { "format": "currency|percent|progress|rating", "symbol": "¥", "max": 1, "precision": 2 }
```

- 没有或 `display: null` 就是普通数字；`format` 不含 `number`；`symbol` / `max` 的搭配规则同上，`precision` 可选 0..8（缺省 2）。规范化后货币必带 `symbol`，进度 / 评分必带 `max`。
- 结果不是数值（如 `resultType` 为文本、汇总 `agg` 为 `count`）时带 `display` → 400 `VALIDATION_FAILED`，`details.field` 为 `options.display`。
- 前端解析顺序：显式 `display` 优先；汇总 / 条件汇总其次继承当前可见来源字段的格式，来源被行列权限隐藏时降级为普通数字；多指标混合公式不推测货币，旧指标若已显式乘以 100 保持普通格式。
- 汇总列口径建好后仍不可改，但去掉 `display` 后口径相同时允许只改 `display`（见 [M7 §2.1](API-M7.md#21-字段元数据)）。

### 公式函数集（P1、P2）

同行公式白名单共 31 个函数，按分类：

| 分类 | 函数 |
|---|---|
| 逻辑 | `IF(c,a,b)` 惰性、`NOT(x)`、`AND(…)`、`OR(…)`（1..32 项） |
| 日期 | `TODAY()`、`DAYS(a,b)`、`YEAR(d)`、`MONTH(d)`、`DAY(d)`、`WEEKDAY(d)` 周一=1、`EOMONTH(d,n)`、`DATEADD(d,n,"day|week|month|year")` |
| 文本 | `CONCAT(…)`、`LEN(s)`、`LEFT(s,n)`、`RIGHT(s,n)`、`CONTAINS(s,sub)`、`UPPER`、`LOWER`、`TRIM`、`SUBSTITUTE(s,old,new)` |
| 数学 | `ROUND(x[,n])`、`ABS(x)`、`MIN(…)`、`MAX(…)`（1..32 项）、`FLOOR(x)`、`CEILING(x)`、`MOD(x,y)`、`POWER(x,y)` |
| 空值 | `ISBLANK(x)`、`COALESCE(…)`（1..32 项，惰性） |

- 日期入参：`YYYY-MM-DD` 按日历日；带时间的值（`dateTime` / `createdAt` 的 RFC3339）按**请求时区**转本地日；其它类型报「需要日期」。`TODAY()` 与 `EOMONTH` / `DATEADD` 的结果都是 `YYYY-MM-DD`；目标日不存在时取当月末（1 月 31 日 +1 月 → 闰年 02-29）。单位不分大小写，`n` 为整数，非法单位、除零、负数开偶次根、负长度、空查找串等进 `formulaErrors`；空值传播为 null。
- `ISBLANK` 的「空」是 null 或空串；`COALESCE` 返回首个非空，不求值后面的参数。`MOD` 按向下取整的商求余。`LEN` 按 Unicode 标量计数，`SUBSTITUTE` 替换全部非重叠匹配，结果长度有上限。
- 时间口径：读路径与写响应按请求时区落本地日，筛选物化与统计派生共用同一个 today。单条读取、创建、更新及批量写入接受可选查询参数 `timeZone`，省略时使用空间默认时区。自动化执行与 worker 按 UTC。
- 聚合公式方言（指标卡 `aggregate.expr`）不变：`MIN` / `MAX` 仍只接单字段，其它新增函数不对聚合方言开放。

### 公式保存错误码

建字段 / 改字段时表达式有问题不再统一报 400，`details` 均为 `{"field":"options.expression","reason":"…"}`：

| 状态 | 码 | 场景 |
|---|---|---|
| 422 | `FORMULA_PARSE_ERROR` | 词法 / 语法错、未知函数、实参个数不对、引用了关联 / 附件 / 按钮字段、嵌套超 32 层 |
| 422 | `FORMULA_CYCLE` | 循环引用（含引用自己） |
| 422 | `FORMULA_REF_UNKNOWN` | 引用的字段 id 不在表里 |
| 400 | `VALIDATION_FAILED` | 表达式为空或超 4096 字节、`resultType` 不合法 |

运行期错误（如 `DATEADD` 单位非法）不拦保存，进记录的 `formulaErrors`。

## 第 5 批增补（2026-12-25）

<a id="text-format"></a>

### 文本格式：邮箱 / 网址 / 电话（F3）

单行文本的 options 可带一个键：`{"format":"email"}` / `{"format":"url"}` / `{"format":"phone"}`。不带、`{}` 或 `"plain"` 都是普通文本，读到的 `options` 与其它无选项字段一样是 `{}`（旧字段往返不变）。**输入仍是文本**：电话不做数值化，加号与前导零原样保存，CSV 与机器导出都是原文本。与 F1 的数字格式靠取值区分：`number / currency / …` 只属于数字字段，这四个值只属于单行文本。

| 键 | 取值 | 规则 |
|---|---|---|
| `format` | `plain`（默认）/ `email` / `url` / `phone` | 只能单独出现。带其它键 → 400 `VALIDATION_FAILED`，`details.field` 为 `options`；取值不合法（不认识或大小写不对的字符串、非字符串、数字字段的取值如 `currency`）→ `options.format`，原因形如「format 必须是 number|currency|percent|progress|rating|plain|email|url|phone 之一，收到 mailto」；`null` 等于没带（与数字字段同一规则）；非单行文本字段带这四个值 → 400，`details.field` 为 `options`（如「number 类型的字段不接受这种 options」） |

值的最终校验在服务端 `normalize_value`，**所有写路径一致**：单条创建 / 更新、批量写入、字段默认值、唯一值、导入映射、网格批量粘贴、公开表单提交。

- 先拒绝控制字符（含换行、制表符；原因给码位，如「邮箱不能包含控制字符（U+000A）」），再裁首尾空白；裁后为空视为空值，交给必填规则（422 `REQUIRED_NULL_VALUES`）。普通文本走旧规则：不裁空白、不校验内容，这些字面内容照常保存。
- `email`：单个地址，仅 ASCII——`@` 前是 atext 与点（点不在首尾、不连续）且 ≤ 64 字符，总长 ≤ 254，`@` 后至少两段域名。带显示名、尖括号、多个地址、非 ASCII 都拒。
- `url`：必须以 `http://` 或 `https://` 开头且紧跟主机名首字符（`https:///path` 按用户意图视为缺主机），不含空白，经 WHATWG 解析后主机非空。`javascript:`、`mailto:`、`ftp:`、相对路径都拒。
- `phone`：≤ 32 字符、3–20 位数字，只允许数字与空格、`-`、`.`、`(`、`)`，加号只能在最前并紧跟数字。
- 错误原因不带原值（如「应是单个邮箱地址，如 name@mail.example.com」「电话只能包含数字与空格、-、.、(、) 分隔符，加号只能在最前」）。记录写入 400 `VALIDATION_FAILED`，`details.field` 为 `data.<fieldId>`（批量：`inserts[<i>].data.<fieldId>`，整批回滚）；默认值不合规在建 / 改字段时报 400，`details.field` 为 `defaultValue`；唯一值比较的是规范化后的值；导入错误定位到 `sheet / row / column`，`reason` 不带原值（`raw` 按 [M5](API-M5.md) 合同回显用户自己上传的单元格）；公开表单提交同样 400 `VALIDATION_FAILED`，`details.field` 为 `data.<fieldId>`。

**格式收紧前扫旧值**：PATCH 字段把单行文本从 plain（或别的格式）切到 `email / url / phone` 时，服务端扫描该字段所有未删除记录的值；有不合规的 → 400 `VALIDATION_FAILED`，字段**不改**，`details` 为 `{"field":"options.format","reason":"…","count":N,"recordIds":[…]}`（最多列 5 个记录 id），message 形如「options.format：有 2 条记录的值不符合邮箱格式，请先修正再切换；记录：<uuid>、<uuid>」。只给条数与记录定位，不回显原值。切回 plain 或格式不变不扫描、不重写记录：历史值原样保留，无效值在页面上只显示文本。

**显示与输入**：网格格子、记录抽屉等只读位置把 email / phone / url 渲染成 `mailto:` / `tel:` / 原网址链接（`tel:` 去掉空格与括号，其余原样）；网址链接 `target="_blank"` 且 `rel="noopener noreferrer"`。格子里的链接单击就跳转，不选中、不进入编辑（鼠标按下不冒泡、不抢焦点），双击链接也不编辑；键盘（选中后 Enter / 直接输入）照常编辑。表单与公开表单的输入框按格式设 `type`（`email / url / tel`）与 `inputMode`。

**实施偏差**

- 「限定分隔符」首版定为空格、`-`、`.`、`(`、`)`；不含国际前缀 `00`、分机号（`#` / `ext`）与全角数字。
- 邮箱只认 ASCII，不做国际化（IDN、非 ASCII 本地部分）与显示名；多地址输入（逗号 / 分号 / 空格分隔）一律拒，首版不做拆分。
- 收紧扫描每批 1000 条、按 id 顺序取全部未删除记录；`recordIds` 只列前 5 个，总数看 `count`。
- 前端 mock 与服务端共用 [同一组样本](../crates/mt-core/src/text_format_samples.json)（`a+b@example.test`、`+86 010-12345678`、带查询串的 HTTPS 等），vitest 与 Rust 单测各自跑一遍，两边规则改动必须同时通过。
- 字段 PATCH 对单行文本的 options 仍是整体替换（不像数字字段逐键合并）：发 `{"format":"plain"}` 或 `{}` 即切回普通文本，不扫旧值、不改记录。
- 首尾的 U+FEFF（BOM / 零宽不换行空格）与空白一起裁掉：Rust 的 `trim` 不认它、JS 的 `trim()` 认，两端取宽的一边，粘贴带 BOM 的值不会只在服务端被拒（共享样本里有这一条）；夹在中间的仍按规则拒。
- **已知限制**：从回收站恢复的记录不重新校验（恢复只清 `deleted_at`），收紧之后恢复的旧值可能不合规；收紧扫描锁的是字段行，并发的记录写入不锁字段行，极端情况下两边交错可能留下不合规值。两者都按合同的「无效历史值只显示文本」处理，不自动改写，下次编辑保存时才校验。

<a id="within-days"></a>

### 相对天数：未来 / 过去 N 天（Q1）

`is_within` 的 `value` 除了 11 个固定桶名，另接受对象 `{"kind":"next_days","n":3}`（未来 N 天）或 `{"kind":"past_days","n":3}`（过去 N 天）。适用于 `date / dateTime / createdAt / updatedAt` 四类字段；所有走过滤解析的接口一致：记录搜索（视图 / 表两个入口）、保存为视图默认后的重载、看板、统计、导出、日历 / 甘特取数、仪表盘组件数据、公开分享的行与列底统计、权限的行筛选、MCP 的 `query`。

| 项 | 取值与边界 |
|---|---|
| `kind` | `next_days`（未来）/ `past_days`（过去）。缺失或 `null` → `details.field` = `filter.is_within.value.kind`，原因「缺少 kind；kind 应为 next_days（未来 N 天）或 past_days（过去 N 天）」；别的值 → 同路径，原因「kind 应为 next_days（未来 N 天）或 past_days（过去 N 天）」 |
| `n` | 整数 1–1000。缺失 / `null` → `filter.is_within.value.n`，原因「缺少 n；n 应为 1–1000 的整数（天数）」；负数 / 小数 / 字符串 / 布尔 → 同路径，原因「n 应为 1–1000 的整数（天数）」；0 → 同路径，原因「n 至少为 1：未来/过去 N 天 不含今天，n 为 0 就是空区间」；超过 1000 → 同路径，原因「n 不能超过 1000」 |
| `value` 整体 | 既不是字符串也不是对象（数组、数字等），或桶名不认识 → `filter.is_within.value`，原因「应为区间名（如 today）或 {"kind":"next_days","n":3} 对象」/「区间名不认识：可用 today / … / last_year，或 {"kind":"next_days"|"past_days","n":1–1000}」。对象里多余的键忽略，等于 `null` 的键视为没带 |
| 未来 N 天 | 半开区间 `[明天零点, 今天 + n + 1 天零点)`：从明天起的 n 个自然日，不含今天 |
| 过去 N 天 | 半开区间 `[今天 − n 天零点, 今天零点)`：截至昨天的 n 个自然日，不含今天 |
| 日期列（`date`） | 按日比较：值落在起止日期内（含两端日期）即命中，与 `timeZone` 无关 |
| 时间戳列（`dateTime` / `createdAt` / `updatedAt`） | 按请求时区取两个本地午夜再换算成 UTC，SQL 为 `>= 下界 AND < 上界`：上界零点整与空值都不命中 |

错误一律 400 `VALIDATION_FAILED`，`details.field` 落在 `value` 路径上，原因不回显原值。时区取请求的 `timeZone`（缺省为系统设置 `general.defaultTz`）。**自然日不是 24 小时**：边界是本地午夜，不用 `n × 24h`——America/New_York 2026-03-08 春令时 `next_days n=2` 的区间是 47 小时，2026-11-01 秋令时是 49 小时；固定桶 `tomorrow / this_week` 等在夏令时日 / 周同样按本地午夜算（不是 24h 的倍数）。共享样本 [within_samples.json](../crates/mt-core/src/within_samples.json) 里有这些用例（含 America/Santiago 零点不存在的一天），Rust 单测与前端 vitest 读同一文件。

**三处「是否含今天」对照**

| 位置 | 写法 | 含今天？ | 说明 |
|---|---|---|---|
| 视图 / 统计 / 导出 / 看板筛选的 `is_within` | `{"kind":"next_days","n":N}` / `past_days` | 否 | 本文；未来从明天起、过去到昨天止 |
| 仪表盘相对筛选（`DateValue.relative`） | `{"direction":"last","count":1,"unit":"month","includeToday":true}` | 由 `includeToday` 决定 | [仪表盘筛选方案](仪表盘筛选方案.md)、`mt-core/dashboard_filter.rs`，本次未改 |
| 自动化「指定日提醒」触发器 | `RelativeDate { fieldId, daysBefore, time }` | 否（只取恰好提前 N 天的那一天） | `mt-core/automation.rs`，仍走自己的路径，不受 `is_within` 影响 |

**页面**：条件菜单里直接选「未来 N 天 / 过去 N 天」并在旁边输入 N，回车或失焦保存、Esc 恢复为上次保存的值，不是 1–1000 的整数就地标红不保存（下方仍显示上次保存的起止日期）；起止日期按浏览器时区算并标注「不含今天」；从固定桶切过来不带 N；筛选含相对时间时，页面跨过本地午夜或回到前台会重新取数。视图默认筛选里保存的是 `{kind,n}` 对象本身，不冻结成具体日期。

**实施偏差**

- 差距清单写的是 `next_days(n)` 函数式取值，落地为 `{"kind":"next_days","n":N}` 对象（与设计「建议合同」一致）。
- 固定桶的桶名写错原来报 `filter.is_within`，现在报 `filter.is_within.value`，与对象取值的错误路径同一层级；固定桶本身 11 个名字、周从周一开始都没变。
- 原先把「任何对象值」都视为 `currentUser` 动态令牌（权限 / 视图保存 / 公开分享据此判断能否发布），现在只认单键 `{"token":"currentUser"}`，否则带 `{kind,n}` 的视图筛选存不进视图默认、也发布不了。副作用：多键 `{"token":"currentUser","userId":"…"}` 配 `contains` 不再按令牌处理，错误路径从 `filter.value`（当前用户只能用于成员字段）变为该运算自己的 `filter.contains`（value 格式不对）；单键令牌的行为不变。
- 表单视图的分享 / 轮换（`POST /views/:id/share` 与 `POST /views/:id/share/rotate`）前会把保存的筛选按当前表结构编译一遍：存量配置里绕过保存时校验的坏条件 → 400 `VALIDATION_FAILED`，`details.field` 与保存时相同（如 `filter.is_within.value.n`），不会留下 token。
- JSON 里 `n` 只认整数：`1.0` 服务端拒（`value.n`），浏览器端 `Number.isInteger(1.0)` 为真所以页面不会拦——以服务端为准；页面输入框只认 1–4 位十进制数字，`1e2` / `0x10` / `3.0` 都标红。
- 零点不存在的时区（夏令时在零点拨快，如 America/Santiago 9 月第一个周日 00:00 → 01:00）：本地零点按切换前的偏移解释，落在切换瞬间（当地 01:00），前后端一致；零点出现两次时取早的一次。
- 前端内存求值（mock、仪表盘预览）里日 / 周 / 月 / 年各桶的边界与右端改为按给定时区的日历边界、毫秒精度（原按 24h 倍数、秒精度），与服务端一致；`date` 字段仍按 UTC 纯日期，行为不变。

## 0. 通用约定

- 前缀 `/api/v1`，请求与响应都是 UTF-8 JSON。
- 所有 id 是 UUID 字符串（UUIDv7，按创建时间递增）。
- 时间一律 RFC3339 UTC，形如 `2026-12-10T01:30:00.000Z`。
- PATCH 是部分更新：只改请求体里出现的键；传 `null` 表示清空。
- 删除成功返回 `204` 无响应体；软删除（进回收站，M1 不提供恢复接口）。
- 出错统一返回：

```json
{ "error": { "code": "WRITE_CONFLICT", "message": "该记录已被他人修改", "details": { "expectedVersion": 3, "currentVersion": 4, "current": { "...Record..." : "" } } }
```

M1 会用到的错误码（全量见说明书 §8）：

| code | HTTP | 场景 |
|---|---|---|
| VALIDATION_FAILED | 400 | 参数不合法。`details` 形如 `{"field":"inserts[2].data.<fieldId>","reason":"不是合法的数字"}` |
| RESOURCE_NOT_FOUND | 404 | id 不存在或已删除 |
| DUPLICATE_VALUE | 409 | 同一 Base 内表重名 / 同一表内字段重名 |
| DISPLAY_FIELD_IN_USE | 409 | 删除主字段（主字段不能删，只能换） |
| REQUIRED_NULL_VALUES | 422 | 必填字段为空。`details` = `{"fieldIds":["…"],"field":"data.<fieldId>"}`（`field` 指到第一个空的必填字段；批量写入时前面带条目序号，如 `inserts[1].data.<fieldId>`） |
| WRITE_CONFLICT | 409 | `expectedVersion` 与当前 `version` 不符。`details` 带 `current`（服务端最新记录），前端据此提示「已被他人修改」 |
| FILTER_FIELD_UNKNOWN / SORT_FIELD_UNKNOWN | 400 | 筛选 / 排序引用了这张表没有的字段 |
| CURSOR_INVALID / CURSOR_STALE | 400 | 游标解不开 / 排序、筛选、分组、时区或访问范围已变化 |
| PAYLOAD_TOO_LARGE | 413 | 请求体超过 2 MB |
| UNSUPPORTED_MEDIA_TYPE | 415 | `Content-Type` 不是 `application/json` |

## 1. 资源形状

### Base

```json
{ "id": "0192…", "name": "家庭经营", "icon": "🏠", "color": "blue", "createdAt": "…", "updatedAt": "…" }
```

`icon` 是 emoji 或空串；`color` 是调色板键（见 §1.5）。

### Table（含字段与视图）

```json
{
  "id": "…", "baseId": "…", "name": "收支流水", "description": null,
  "primaryFieldId": "…", "position": 1024,
  "fields": [ Field… ], "views": [ View… ],
  "createdAt": "…", "updatedAt": "…"
}
```

### Field

```json
{
  "id": "…", "tableId": "…", "name": "金额", "type": "number",
  "options": { "precision": 2 },
  "isPrimary": false, "isRequired": false, "isUnique": false,
  "defaultValue": null, "description": null, "position": 2048,
  "createdAt": "…", "updatedAt": "…"
}
```

**字段类型（M1 全集）与单元格值格式**（`Record.data[<fieldId>]` 里的 JSON）：

| type | 值格式 | options | 可写 |
|---|---|---|---|
| singleLineText | 字符串 | 无；可选 `{"format":"email|url|phone"}` 见第 5 批增补 | 是 |
| longText | 字符串（≤ 20000 字） | 无 | 是 |
| number | 数字 | `{"precision": 0..8}`（默认 2），可选 `format` / `symbol` / `max` 见第 2 批增补 | 是 |
| autoNumber | 整数，服务端按表自增分配 | 无 | 否（传入会被忽略） |
| singleSelect | 选项 id 字符串 | `{"choices":[{"id":"a1b2c3d4","name":"已支付","color":"green"}]}` | 是 |
| multiSelect | 选项 id 字符串数组 | 同上 | 是 |
| checkbox | 布尔 | 无 | 是 |
| date | `"YYYY-MM-DD"` | 无 | 是 |
| dateTime | `"YYYY-MM-DDTHH:mm:ss.sssZ"`（UTC，固定 3 位毫秒） | 无 | 是 |
| createdAt / updatedAt | 同 dateTime | 无 | 否（取记录自身时间，传入会被忽略） |

- **主字段**：每张表恰有一个 `isPrimary: true` 的字段，当前支持 `singleLineText` 或 `autoNumber`；不能删除（409 `DISPLAY_FIELD_IN_USE`）。`autoNumber` 主字段由系统生成，不需要在创建记录时填写。
- **选项**：`id` 是字段内唯一的 8 位短码，由服务端生成；`name` 1–100 字；`color` 是调色板键。改 options 时按 `id` 对齐：已有的改名字 / 颜色，没有的是新增，消失的是删除（删除选项会把它从所有记录里摘掉；空选项的记录保留为空）。
- **写入忽略**：`autoNumber / createdAt / updatedAt` 与不认识的字段 id —— 不认识的字段 id 会报 400（`VALIDATION_FAILED`），只读字段静默忽略。
- **空值**：不传或传 `null` 即空。必填字段为空 → 422 `REQUIRED_NULL_VALUES`。建记录时没给值的字段用 `defaultValue`（若有）。
- **网格新增记录**：「新增记录」在网格末尾打开整行草稿，各可写字段可同时编辑。填写后按回车或点击新增，一次提交整行。必填项缺失或提交失败时保留草稿。
- **名称**：1–255 字，前后空白会被裁掉；同一表内不能重名。

### View（M1 只有网格视图；每张表建表时自带一个）

```json
{
  "id": "…", "tableId": "…", "type": "grid", "name": "表格", "position": 1024,
  "config": {
    "fieldOrder": ["fieldId…"],
    "hiddenFieldIds": ["fieldId…"],
    "columnWidth": { "<fieldId>": 180 },
    "filter": null,
    "sort": []
  },
  "createdAt": "…", "updatedAt": "…"
}
```

`config` 各键的含义：

- `fieldOrder`：列的显示顺序（**只列可见字段**）；不在列表里的字段排在最后。
- `hiddenFieldIds`：隐藏的字段。主字段不可隐藏（服务端会自动把它移出）。
- `columnWidth`：列宽（px），没有的用默认 180。
- `filter` / `sort`：视图保存的筛选与排序，形状见 §3；`null` / 空数组表示没有。

### Record

```json
{
  "id": "…", "tableId": "…", "version": 3,
  "data": { "<fieldId>": "换厨房水龙头", "<numberFieldId>": 120.5, "<selectFieldId>": "a1b2c3d4" },
  "createdAt": "…", "updatedAt": "…", "createdBy": "<userId>", "updatedBy": "<userId>"
}
```

- `data` **包含全部未删除字段**（含 `createdAt / updatedAt` 这类只读字段的值）；视图的列显隐 / 顺序是呈现配置，由前端据 `view.config` 渲染。
- `version` 从 1 起，每次写 +1，是乐观锁依据。

### 调色板（`color` 的取值）

`gray brown orange yellow green cyan blue purple pink red teal` 各配一个浅色变体（加后缀 `Light`，如 `blueLight`），共 22 个。选择项 `color` 可为 `null`（默认灰）。

## 2. 端点

### 2.1 Base

| 方法与路径 | 请求体 | 响应 |
|---|---|---|
| GET `/bases` | — | `{"items":[Base…]}`（按创建时间） |
| POST `/bases` | `{"name":"家庭经营","icon":"🏠","color":"blue"}`（`name` 必填） | 201 Base |
| GET `/bases/:baseId` | — | `{"base":Base,"tables":[Table…]}` |
| PATCH `/bases/:baseId` | `{"name"?,"icon"?,"color"?}` | Base |
| DELETE `/bases/:baseId` | — | 204（连同其表一起软删除） |

### 2.2 Table

| 方法与路径 | 请求体 | 响应 |
|---|---|---|
| GET `/bases/:baseId/tables` | — | `{"items":[Table…]}`（含 fields、views，按 position） |
| POST `/bases/:baseId/tables` | 见下 | 201 Table |
| GET `/tables/:tableId` | — | Table |
| PATCH `/tables/:tableId` | `{"name"?,"description"?}` | Table |
| DELETE `/tables/:tableId` | — | 204 |

建表请求体：

```json
{ "name": "收支流水", "description": null, "primaryFieldName": "摘要", "primaryFieldType": "singleLineText",
  "fields": [ { "name": "金额", "type": "number", "options": {"precision": 2}, "isRequired": false, "isUnique": false } ] }
```

`primaryFieldName` 默认 `"标题"`；`primaryFieldType` 默认 `"singleLineText"`，可选 `"autoNumber"`；`fields` 可省略。建表会同时建好主字段和一个默认网格视图（`name` = `"表格"`）。每张表最多一个自动编号字段，包含主字段在内。预置 `fields` 支持 `singleLineText`、`longText`、`number`、`autoNumber`、`singleSelect`、`multiSelect`、`checkbox`、`date`、`dateTime`、`createdAt`、`updatedAt`、`attachment`；按钮、关联和汇总字段需要建表后在字段设置里完成配置。

`isUnique` 默认 `false`，建表预置字段、建字段和改字段都可设置。设为 `true` 后，同一张表中非空值必须唯一；`null`、空字符串和空数组不参与冲突检查，软删除记录也不参与。已有值重复时不能启用；写入重复值返回 409 `DUPLICATE_VALUE`，`details.fieldId` 指向字段。只读、附件和关联字段不能设置唯一值。完整持久化及生命周期规则见 [API-M8](API-M8.md)。

### 2.3 Field

| 方法与路径 | 请求体 | 响应 |
|---|---|---|
| POST `/tables/:tableId/fields` | `{"name","type","options"?,"isRequired"?,"isUnique"?,"defaultValue"?,"description"?}` | 201 Field（排在最后） |
| PATCH `/fields/:fieldId` | `{"name"?,"options"?,"isRequired"?,"isUnique"?,"defaultValue"?,"description"?}`（M1 不支持改 `type`） | Field |
| DELETE `/fields/:fieldId` | — | 204 |

### 2.4 View

| 方法与路径 | 请求体 | 响应 |
|---|---|---|
| GET `/views/:viewId` | — | View |
| PATCH `/views/:viewId` | `{"name"?,"config"?}`；`config` 是**部分合并**（只替换出现的键） | View |

### 2.5 Record

**查询**（主入口；GET 与 POST 等价，GET 把参数放 query string，POST 放 JSON 体）：

| 方法与路径 | 参数 | 响应 |
|---|---|---|
| POST `/views/:viewId/records/search` | 见下 | `{"records":[Record…],"page":{"limit":50,"nextCursor":null,"total":123}}` |
| GET `/views/:viewId/records?limit=&cursor=&filter=&sort=&timeZone=` | 同上（`filter` / `sort` 是 URL 编码的 JSON 串） | 同上 |

查询参数：

```json
{
  "filter": { "conj": "and", "children": [ { "fieldId": "…", "op": "gte", "value": 100 } ] },
  "sort": [ { "fieldId": "…", "direction": "desc" } ],
  "limit": 50,
  "cursor": null,
  "timeZone": "Asia/Shanghai"
}
```

- `filter` / `sort` **不传** → 用视图保存的；传 `null` / `[]` → 明确不用。
- `limit` 默认 50，最大 1000。
- `cursor` 是上一页的 `page.nextCursor`。**不用 offset**。服务端按 `(排序键…, id)` 做 keyset 分页。
- `page.total` 只在第一页（请求不带 cursor）返回，是与筛选匹配的总行数。
- 默认排序（没有 `sort`）：记录的手动顺序 `position`，再按 `id`。
- **空值一律排最后**（升序、降序都是）。
- 单选 / 多选按**选项顺序**排（即 `options.choices` 的先后）。
- `timeZone` 用于日期的「今天 / 本周 / 本月」这类相对区间，默认 `Asia/Shanghai`。

| 方法与路径 | 请求体 | 响应 |
|---|---|---|
| GET `/records/:recordId` | — | Record |
| POST `/tables/:tableId/records` | `{"data":{<fieldId>:值,…}}` | 201 Record（加到末尾） |
| PATCH `/records/:recordId?expectedVersion=N` | `{"data":{<fieldId>:值或null…}}`（部分更新） | Record；版本不符 → 409 |
| DELETE `/records/:recordId?expectedVersion=N` | — | 204；版本不符 → 409 |
| POST `/tables/:tableId/records/bulk` | 见下 | `{"inserted":[Record…],"updated":[Record…],"deleted":["id…"]}` |

`expectedVersion` 可省略（省略 = 不校验，后写覆盖先写；界面上编辑单元格必须带）。

批量请求体（整个请求在一个事务里，要么全成要么全败；三类合计 ≤ 1000 条）：

```json
{
  "inserts": [ { "data": { "<fieldId>": "…" } } ],
  "updates": [ { "id": "…", "expectedVersion": 2, "data": { "<fieldId>": null } } ],
  "deletes": [ { "id": "…", "expectedVersion": 2 } ]
}
```

`updates` 与 `deletes` 中的记录 id 合计必须唯一；同一记录不能在一次批量请求里出现两次。重复时返回 400 `VALIDATION_FAILED`，`details.field` 指向重复项的 `updates[i].id` 或 `deletes[i].id`。

### 2.6 撤销（C1，2026-12-25 落地）

登录会话（Cookie）经 2.5 的四个写接口成功写入后，响应头带 `X-MT-Transaction-Id`（应用生成的 UUID；`204` 也带）。一次请求 = 一个事务；空批量不签发。个人令牌（含 MCP）、匿名、导入、自动化、公开表单与结构变更不签发，也就不能撤销。

| 方法与路径 | 角色 | 响应 |
|---|---|---|
| POST `/transactions/:txnId/undo` | 签发人本人，且对受影响字段仍有写权限 | `{"transactionId":"…","undoneAt":1734900000000,"records":[{"recordId":"…","tableId":"…","op":"reverted","version":4}]}` |

- `op`：`reverted`（撤销修改，回填旧值）、`removed`（撤销新增 → 进回收站，与删除一致）、`restored`（撤销删除 → 出回收站）。连带行（双向关联的镜像）随主边一起回放：只有确实被回写的连带行才出现在 `records` 里（`reverted`），主边回填时已经带到位的不再写、不占版本、不出现。
- 撤销本身是一次新写入：每个受影响记录版本 +1，照常进历史与实时事件，历史 `source` 带 `{"undoOf":"<txnId>"}`；按来源排除副作用——不触发自动化、不外发 Webhook / 出站通知、不通知关注者。此前已发出的邮件 / 通知不会撤回。
- 重复请求：已撤销的事务原样返回第一次的结果（200），不再改记录。
- 校验顺序：身份 → 时限 → 全部明细（记录存活、写后版本或连续撤销链、字段仍在且类型未变、必填、唯一、关联目标存活、附件未清理、权限）→ 一次性回填。任一不过整批 409，什么都不改。
- 连续撤销同一记录：只允许沿本人已撤销的链回退（1→2→3，撤 3 回到 2，再撤 2）；中间夹了别人的写入（哪怕是别人的撤销）→ 409 `version_changed`。例外：撤销新增时记录内容与新增时一模一样（改过又撤回）也算未变。
- 保留：动作与明细保留 24 小时，由 worker 清理；前端每个标签页只压最近 50 次。

错误码（注册表只增不改）：

| 错误码 | HTTP | 什么时候 |
|---|---|---|
| `UNDO_NOT_FOUND` | 404 | 事务不存在、不是本人的（不区分） |
| `UNDO_EXPIRED` | 410 | 超过 24 小时 |
| `UNDO_CONFLICT` | 409 | `details.reason`：`record_gone`（记录被彻底删除）、`record_deleted`（要回填 / 撤销新增的记录在回收站）、`record_restored`（要撤销的删除已被别人恢复）、`version_changed`、`field_deleted`、`field_type_changed`、`required_field`、`unique_conflict`、`link_target_gone`、`attachment_gone`、`link_changed`（镜像对端已被改过）、`cascade_op`；`details.recordId` / `details.fieldId` 点名 |

前端（[API-M4 §9](API-M4.md#9-撤销c1的身份副作用与实施偏差2026-12-25)）：栈按账号、按标签页（sessionStorage）隔离，只压成功的记录写入；Ctrl/Cmd+Z 在输入框 / 下拉 / 可编辑区域里是原生撤销，其它地方撤销栈顶一次写入；工具栏「撤销」按钮提示栈顶动作；退出账号清栈。

## 3. 筛选与排序的形状

**筛选条件树**（最多 5 层嵌套、合计 ≤ 50 条规则）：

```json
{ "conj": "and", "children": [
    { "fieldId": "…", "op": "gte", "value": 100 },
    { "conj": "or", "children": [ { "fieldId": "…", "op": "eq", "value": "a1b2c3d4" },
                                  { "fieldId": "…", "op": "is_empty" } ] }
] }
```

- 组：`{"conj":"and"|"or","children":[组|规则…]}`；规则：`{"fieldId","op","value"?,"value2"?}`。`children` 为空的组视为恒真。
- 空组 / 单规则组都合法。

**算子白名单**（按字段类型开放，其余一律 400）：

| 类型 | 可用算子 |
|---|---|
| singleLineText / longText | eq neq ieq nieq contains not_contains starts_with ends_with is_empty is_not_empty |
| number / autoNumber | eq neq gt gte lt lte in not_in is_between is_empty is_not_empty |
| singleSelect | eq neq in not_in is_empty is_not_empty（值是选项 id） |
| multiSelect | contains contains_all not_contains is_empty is_not_empty（值是选项 id **数组**） |
| checkbox | eq（值 true/false）is_checked is_not_checked |
| date / dateTime / createdAt / updatedAt | eq neq gt gte lt lte is_between is_within is_empty is_not_empty |

说明：

- 文本的 `contains / starts_with / ends_with` **忽略大小写**；`eq` 区分大小写，`ieq` 不区分。空串 ≠ null，但 `is_empty` 两者都算空。
- `in / not_in` 的 `value` 是数组；`not_in` 包含空值行。`is_between` 用 `value`（下界）与 `value2`（上界），**闭区间**。
- `multiSelect.contains` = 含有其中任意一个；`contains_all` = 全部含有；`not_contains` = 一个都不含（含空值行）。
- `date` 的值用 `YYYY-MM-DD`；`dateTime` 的值用 RFC3339（带时区偏移也可以，服务端换算成 UTC）。给 `date` 字段传带时间的值只取日期部分。
- `is_within` 的 `value` 是桶名：`today yesterday tomorrow this_week last_week next_week this_month last_month next_month this_year last_year`；**周从周一开始**；`dateTime` 按请求的 `timeZone` 划分日界。第 5 批起另接受对象 `{"kind":"next_days","n":3}` / `{"kind":"past_days","n":3}`（未来 / 过去 N 个自然日，不含今天），取值、边界与错误路径见[第 5 批增补](#第-5-批增补2026-12-25)的「相对天数」。
- 值的格式不对（比如给数字字段传 `"abc"`）→ 400 `VALIDATION_FAILED`。

**排序**：`[{"fieldId","direction":"asc"|"desc"}]`，多列按顺序生效；单选 / 多选按选项顺序；空值最后。

## 4. 给前端的约定

- `pnpm dev` 默认将 `/api` 代理到 `http://127.0.0.1:8080`。连接 Compose 应用时使用 `MT_API_TARGET=http://127.0.0.1:8180 pnpm dev`，无后端时使用 `pnpm dev:mock`。
- 生产：后端托管 `web/dist`，非 `/api` 路径回退到 `index.html`（前端用 History 路由，不要用 hash 路由）。
- 界面上每次编辑单元格：`PATCH /records/:id?expectedVersion=` 带上本地已有的 `version`；409 时提示「已被他人修改」并提供「重新载入 / 覆盖」。
- 新增行后若被当前筛选隐藏，要提示「已新增，但被当前视图的筛选条件隐藏」（前端用返回的 Record 在本地按同一筛选判断，或新增后直接重取）。
