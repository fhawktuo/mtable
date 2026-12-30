# 连接与调用示例

在 mtable 的 Base 设置中创建 MCP key。只读任务使用只读 key。写入任务需要写权限和创建人的编辑者角色。密钥明文只显示一次。

客户端连接地址为 `https://<你的站点>/api/v1/mcp`，请求头使用 `X-API-Key` 或 `Authorization: Bearer <key>`。按客户端要求配置密钥，避免提交真实凭据。服务端使用 Streamable HTTP，支持旧版握手和新版逐请求协议。

支持此配置格式的客户端可参考以下片段，替换地址和密钥。

~~~json
{"mcpServers":{"mtable":{"type":"http","url":"https://<你的站点>/api/v1/mcp","headers":{"X-API-Key":"<MCP_KEY>"}}}}
~~~

以下为工具的 arguments 示例，工具名称写在代码块前。先用实际返回的表名和字段替换示例。

## 查询与统计

`getTableSchema`

~~~json
{"table":"流水"}
~~~

`queryRecords`

~~~json
{"table":"流水","view":"待处理","fields":["金额","状态"],"valueFormat":"names","filter":[{"field":"金额","op":"gte","value":100}],"sort":[{"field":"金额","direction":"desc"}],"limit":50}
~~~

`countRecords`

~~~json
{"table":"流水","filter":[{"field":"状态","op":"eq","value":"待处理"}]}
~~~

`aggregate`

~~~json
{"table":"流水","aggregates":[{"field":"金额","fn":"sum"}],"groupBy":{"field":"日期","granularity":"month"}}
~~~

## 写入

`createRecords`

~~~json
{"table":"流水","records":[{"标题":"采购","金额":120,"状态":"待处理"}]}
~~~

`updateRecords`

~~~json
{"table":"流水","records":[{"id":"<记录 UUID>","fields":{"状态":"完成"},"expectedVersion":2}]}
~~~

`deleteRecords`

~~~json
{"table":"流水","recordIds":["<记录 UUID>"],"expectedVersions":[2]}
~~~

单选可给选项名称或 ID，多选可给名称数组。关联字段传目标记录 ID 数组。汇总、公式和系统字段由服务端计算或维护。

## 结构

`createTable`

~~~json
{"name":"客户","primaryFieldName":"客户名","fields":[{"name":"额度","type":"number","options":{"precision":2}}]}
~~~

`createField`

~~~json
{"table":"流水","field":{"name":"客户","type":"link","options":{"tableId":"<客户表 UUID>","multiple":false}}}
~~~

关联后可通过 `createField` 创建 rollup，options 使用 `linkFieldId`、`targetFieldId` 和 `agg`。条件汇总使用 `tableId`、`targetFieldId`、`agg` 和可选的 `filter`。修改字段时使用 `updateField` 的 `changes`，现有字段类型和关联指向不可更改。
