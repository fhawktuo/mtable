# 参考实现调研：OpenLark Base + 飞书多维表格

> OpenLark 源码：openlark （纯 Rust + 自研 GPU UI + TS SDK）
> 许可：应用部分双轨许可（源码可读、不可商用衍生），SDK 部分免费但须署名。
> 飞书侧已于 2026-12 通过官方帮助文档核实（链接见文末）。

## 0. 前提判断：OpenLark 的 Base 是三套并存

| 层 | 位置 | 性质 |
|---|---|---|
| TS SDK 引擎 | packages/base-sdk/src/（base.ts 841 / query 285 / formula 456 / dashboard 252 行） | 真正的多表引擎，有测试，支持任意表/字段 |
| Rust 引擎 | crates/openlark-core/src/base_engine.rs（2561 行） | TS 的 1:1 移植（FieldType::ALL 注释写明 matching packages/base-sdk） |
| 桌面 UI | crates/openlark-ui/src/views/base.rs(3290) / base_views.rs(3923) | **固定九列演示态**（title/owner/status/priority/estimate_days/progress/due_date/module_tag/done） |

UI 与引擎之间只有 build_engine_fields_and_records（base_views.rs:592-652）一个窄桥，渲染本身不读引擎。服务端 routes.rs 的 BaseRecord 更是硬编码九字段结构体，query_base(:4990-5026) 只接 q/status/owner/priority 四个参数。
→ **「文档描述的 Base」和「用户点得到的 Base」差距很大**。

## 1. 数据模型

- BaseTable{id,baseId,name,position,isDefault}
- BaseField{id,tableId,name,type,isPrimary?,description?,options?,optionColors?,formula?,position?,multiple?,defaultValue?,targetTableId?,linkFieldId?,lookupFieldId?}
- BaseRecord{id,baseId,tableId,cells:Record<string,BaseCell>,position,creatorId?,createdAt?,updatedAt?}；BaseCell = string|number|boolean|string[]|number[]|AttachmentRef[]
- BaseView{id,baseId,tableId,type,name,config:ViewConfig,pos}
- Rust 侧 BaseSnapshot{tables,fields,records,views,dashboards} 是持久化单元。

**23 种字段**：text, number, select, checkbox, date, multi_select, person, attachment, created_by, created_at, modified_at, url, phone, email, rating, formula, link, lookup, currency, progress, autonumber, button, location。Rust FieldType 23 变体逐项对应。

与 NocoDB UITypes 对照：text→SingleLineText/LongText；number→Number/Decimal；date→Date/DateTime；person→Collaborator/User；progress→Percent；location→GeoData；link→LTAR/Links；其余一对一。
**OpenLark 没有独有类型**，全部落在 NocoDB 子集内；缺口：Rollup、Count（rollup 只是 UI 枚举名，未实现）、Year/Time/Duration/Colour/JSON/Geometry/Barcode/QrCode/SpecificDBType。

## 2. 视图

SDK 口径 7 种（grid/kanban/gallery/calendar/form/gantt/hierarchy），UI 实际 8（多 Dashboard）。

| 视图 | ViewConfig | UI 实际交互 |
|---|---|---|
| grid | fields,hidden,rowHeight,frozen,fills,filters,sorts,groups | 表头+主体+汇总条。**行高只吃主题 Density(32/38/44)，不读 rowHeight**；筛选仅单一 base_status_filter，排序仅 base_sort_mode 三档 |
| kanban | group | 列 = BaseStatus::ALL 四列**写死**，卡片内联改 8 个字段，「下一步」状态轮转。分组字段不可配置 |
| gallery | card{fields,cover} | 列数按 LayoutProfile 1/2/3；封面是状态色块，非附件图 |
| calendar | endField | 按 due_date 前缀 YYYY-MM- 落格；**当月无数据时用 ((idx*3+2)%total_days)+1 伪分布铺满**（演示兜底） |
| gantt | endField | 时间轴固定 20 天，day_px 34，时长取 estimate_days.clamp(1,14) |
| hierarchy | parentField | base_extras.hierarchy_parents: HashMap<child,parent> 做 DFS 展平，未访问节点有环兜底 |
| form | required,filters | 见下 |

- 甘特依赖存在 base_extras.gantt_dependencies: Vec<(前置id,后继id)>，由 gantt_add_dependency 维护，**只拒自环 from==to，无环检测、无重叠校验**，只画肘形折线+三角箭头。**该向量只在内存，不进 ViewConfig、不落盘**。
- 表单分享：UI 侧链接是 format! 拼的 https://openlark.app/form/{doc_id}/public，「复制公开链接」只弹 toast。服务端另有真实现：POST /api/bases/{id}/views/{vid}/public-form 生成 UUID token 存 meta.form_tok_{token}，GET/POST /api/forms/{token} 匿名提交，但 submit_public_form 只写 title/owner/priority/dueDate（status 固定 Todo、估时固定 1）。
- 表单条件分支 FormBranchRule{target_field,source_field,op: Equals|NotEquals|Contains,expected_value}，**单条件、无 AND/OR 组**。
- ViewRbacPolicy（base_views.rs:293-369，Owner/Editor/Commenter/Viewer + hidden_fields/locked_fields）**纯 UI 模拟，无服务端校验**。
- **致命缺陷**：甘特依赖、层级父子、表单分支、RBAC、自动化规则全在 BaseExtrasState，该结构只 derive(Debug, Clone)、**未 derive Serialize**，刷新即丢。

## 3. 公式引擎

- 手写 tokenizer → Pratt/递归下降 AST：lit | ref | neg | bin{op,l,r} | call{fn_name,args}。
- 优先级 &=1、比较=2、+-=3、*/%=4、^ 右结合。
- **引用语法 [字段名]，同表、按名、大小写不敏感，不支持 [表名].[字段名]**（即无跨表引用）。
- 依赖求值是 DFS 记忆化（visiting/evaluated 双 Set），天然得逆拓扑序；命中 visiting 即写 #CYCLE 并向上 throw。
- verify() 用 dummy 记录把每个公式字段跑一遍收集 #CYCLE。
- **34 个函数**：ABS ROUND FLOOR CEILING MOD POW SQRT INT MIN MAX SUM AVERAGE IF IFS AND OR NOT ISBLANK LEN UPPER LOWER CONCATENATE LEFT RIGHT MID TRIM CONTAINS BLANK VALUE TEXT TODAY NOW YEAR MONTH DAY（Rust 另加 POWER/CONCAT 别名）。
- 错误语义：#VALUE? 类型不匹配、#DIV/0! 除零、#NUM? SQRT 负数、#NAME? 未知函数、#SYNTAX 非法 token、#CYCLE 环。
- 值类型只有 number|string|boolean|null，**无日期类型、无数组类型**；数组/附件降级为逗号拼接字符串。
- 亮点：computedOverrides 机制允许把 lookup 结果注入公式环境，recalculate_table 依赖它做 lookup→formula 链式求值。

与飞书差距：飞书 100+ 函数、支持同文件跨表 SUM([数据表].[字段])（跨多维表格文件不支持）；OpenLark 缺 COUNTIF/SUMIF/AVERAGEIF、FIND/SEARCH/SUBSTITUTE/REGEX、DATEADD/DATEDIF/WEEKDAY、ROUNDUP/ROUNDDOWN/TRUNC。

## 4. 关联与查找

- link：元数据 targetTableId；单元格值 BaseCellValue::Ids(Vec<u64>)，to_id_list 兼容 Ids/Number/Text（逗号分隔 id 串）。
- **只有单向**：resolve_links_and_lookups 遍历本表 Link 字段 → targetTableId → 目标表 isPrimary 字段（无则首字段）→ 拼标签数组 → 写 resolved map，**不写回 cells**。反向 link 自动建立/同步在 base-sdk、base-ui、base_engine 中均无命中（twoWay|two_way|symmetric|双向 全空）。
- lookup：linkFieldId 指向**本表** link 字段，lookupFieldId 指向**目标表**字段。取值：link ids → 逐条在目标表**线性 records.find** → format_text → 空则 Null；单值能 parse::<f64> 返回 Number，否则 Text；多值返回 Strings。**无聚合**。
- **rollup 未实现**：Rust 引擎与 TS SDK 都没有求值路径，全仓只有 UI 枚举名 RollupAgg{Count,Sum,Avg,Min,Max} 与 draft_rollup_agg 按钮；新建 lookup 字段时代码硬编码 link_field_id: Some(1)、lookup_field_id: Some(FIELD_ID_ESTIMATE) 是占位。

对照飞书三件套：飞书 关联记录（可双向、可限制关联范围）+ 引用 Lookup（可多字段）+ 汇总 Rollup（SUM/AVERAGE/COUNT/MAX/MIN/COUNTA），另有「关联筛选：仅显示满足条件的记录」。OpenLark 三项都缺一半以上。

## 5. 查询/过滤/排序/分组

- **11 个运算符**：eq, neq, contains, not_contains, gt, gte, lt, lte, is_empty, is_not_empty, in。
- 语义细节：eq 对数组是「长度与顺序都相等」或「任一元素等于标量」；contains 数组×数组用 Set 判全包含，否则小写子串；gt/lt 先 toNumeric，失败退化字符串字典序。
- **AND/OR 只有一层**（filters:{conj, rules}），**无嵌套条件组**。
- 多列排序支持，**空值恒排最后**（与 asc 无关），平局回落 position 再 id；select 按 options 数组序、数值比数、checkbox 比布尔、其余 localeCompare。
- 分组：TS 单层 groupBy，空值归 (Empty)/__empty__ 且强制排最后；Rust build_groups_recursive 支持多层；UI compute_multilevel_groups 最多两级且不许同字段重复。
- 条件着色 matchFillRule：按规则顺序首个命中返回 color；**只有 packages/base-ui/src/base-view.ts:193 消费，Rust 桌面 UI 完全未用**。
- 选择统计 computeSelectionStats：{count,filled,empty,unique,numericCount,sum,avg,min,max,checkedCount,checkedPct}；**TS 与 Rust 语义不一致**（checkedPct 分母 TS 用 count，Rust 用 bool_count）。
- 缺口：公式字段不参与过滤、lookup 值不可过滤、无相对日期、无「当前用户」、无嵌套 AND/OR、无分词搜索、无跨表 join、条件着色不下发服务端、服务端 query_base 只接 4 个参数。

## 6. 协同与实时

- bt_events 现状：docs/base-event-protocol-design.md 标题即「迁移设计（未启用）」，原话：bt_events.id 是数据库全局自增值…客户端只能当重新读取授权快照的提示…**不是可证明无缺口的实时协议**。
- **没有单元格锁、没有 OT、没有 CRDT、没有版本向量**。
- WS /api/bases/{id}/sync → collab_hub.rs serve_base_ws；BaseRoomState{head_seq,events,peers}；连上发 hello{head}，客户端回 lastSeq 补发增量，环形缓冲 1000 条。
- 但 notify_base_changed 推送载荷恒为 {seq:n, body:{kind:reload}} —— **不是单元格级增量，只是「重新拉一遍」的信号**。
- 写入 patch_base_record 在**全局写锁**内逐字段 if let Some(x) => rec.x = x，即**字段级 last-write-wins**，只接受 status/progress/done/title 四个字段；revision += 1 后广播。并发两人改同一字段后到者静默覆盖，无冲突提示。
- 对比：文档协作 DocRoom 才有 lamport 时钟与 op 日志，Base 是明显降级实现。

## 7. 自动化与仪表盘

仪表盘：6 种 widget（metric|bar|horizontal_bar|pie|line|pivot）、6 种指标（count|sum|avg|min|max|checked_pct）。
computeMetricSummary 针对整表；computeGroupedSeries 按分组字段分桶，multi_select 按元素展开成多桶（一条记录进多个桶），输出 {label,value,sharePct}；date 按 label 字典序排、其余按 value 降序。
**pivot 只有枚举值，没有二维透视实现**（TS/Rust 都退回单维 groupBy）。defaultDashboardWidgets 自动凑齐 6 个 widget。无筛选器/无下钻/无多数据源/无定时快照。

自动化：**未实现可用工作流**。UI 有触发枚举 OnRecordCreated|OnStatusChanged|OnPriorityChanged|OnFieldUpdated 与动作 MarkDoneAnd100|AssignOwnerKay|EscalatePriorityP0|SendWebhookNotice，但 test_run_base_automation 只在本地记录上跑，SendWebhookNotice **不发真实 webhook**。服务端 jobs.rs run_base_automations 每 60s 跑，只执行 trigger 字符串含 schedule/cron/time/interval/daily 的规则，动作仅写 notifications 表。**记录变更类触发在服务端根本不成立**。

## 8. 飞书多维表格能力边界（官方文档核实）

| 维度 | 官方口径 |
|---|---|
| 视图 | 6 种：表格/看板/日历/画册/甘特/表单；视图配置可保护 |
| 字段 | 按 ui_type 细分（1 文本/条码；2 数字/进度/货币/评分；3 单选；4 多选） |
| 公式 | 「支持 100 多个函数」；SUM([数据表].[目标字段]) 可跨数据表；**跨多维表格文件不支持**，官方 FAQ 建议先配置跨文件同步 |
| 高级权限 | 可管控到数据表/记录(行)/字段(列)/视图/仪表盘/页面 |
| 自动化 | 「设定触发条件和执行操作」；另有 Workflow 层（工作流 vs 自动化两类） |
| 仪表盘 | XY 轴族 + 饼/漏斗/词云/雷达/指标卡/排行榜；**支持添加多个数据源表** |
| 单表行数 | 上限 200 万行 |
| 单格上限 | 文本 ≤ 100000 字；人员多选 ≤ 100 个 |
| 开放 API | 单次新增记录 ≤ 500 条；有 TooLargeCell 错误码 |

**两处需修正的前提**：① 飞书 6 视图里**没有「画布视图」**（官方原文是「画册视图」）；② 飞书仪表盘在文件层面是独立的「仪表盘」类型，不是视图的一种；OpenLark 把它并进 BaseViewMode 是自创。

## 9. 自研取舍建议

**MVP 必需**
1. 服务端字段字典 + 动态 schema（OpenLark 最大的结构性错误是 routes.rs 硬编码九字段，导致 SDK 能力全上不了线）。
2. 视图配置持久化（OpenLark 的甘特依赖/层级/表单分支未 Serialize，刷新即丢）。
3. 过滤 + 多列排序 + **嵌套**分组/条件组（11 个运算符 + conj 够用，但必须支持嵌套）。
4. 公式字段引用 + 环检测（DFS 记忆化 + #CYCLE 方案成本极低，直接照抄；函数控制在 30-40 核心集，提前加 COUNTIF/SUMIF 承担半个 rollup）。
5. **行级/字段级权限的服务端强制**（否则 API 直调即绕过；权限后补则所有查询路径都要改）。
6. 单元格级协同的最小实现：**记录 version 乐观锁**，冲突返回 409。

**可后置**
7. rollup（可先用 SUMIF 思路打补丁）。8. 双向关联自动反向维护。9. 甘特依赖环检测与自动排程。10. 画册封面真实附件缩略图。11. 仪表盘 pivot 透视与多数据源。12. 自动化工作流（先做事件流再谈自动化）。13. 飞书式 100+ 函数（常用不超过 20 个）。14. 200 万行规模（先把 link ids → 目标记录 的 HashMap 索引加上）。

## 10. 官方文档链接

- 视图：https://www.feishu.cn/hc/zh-CN/articles/360049067931
- 公式字段：https://www.feishu.cn/hc/zh-CN/articles/360049067853
- 引用数据（跨表）：https://www.feishu.cn/hc/zh-CN/articles/360049067909
- 高级权限：https://www.feishu.cn/hc/zh-CN/articles/962169212093
- 行列权限：https://www.feishu.cn/hc/zh-CN/articles/915018184717
- 自动化流程：https://www.feishu.cn/hc/zh-CN/articles/665088655709
- 工作流 vs 自动化：https://www.feishu.cn/hc/zh-CN/articles/470261575139
- 仪表盘多数据源：https://www.feishu.cn/hc/zh-CN/articles/858919003989
- 行数扩容：https://www.feishu.cn/hc/zh-CN/articles/389918352455
- 常见上限：https://www.feishu.cn/hc/zh-CN/articles/485779748873
- 记录数据结构（开放平台）：https://open.feishu.cn/document/docs/bitable-v1/app-table-record/bitable-record-data-structure-overview
