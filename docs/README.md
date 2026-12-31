# mtable 文档

从[快速开始](../README.md#快速开始)启动服务。想了解具体操作，可以看[使用示例](使用示例.md)。已有实例请先阅读[部署与升级](部署.md)。

[常见问题](FAQ.md) · [发行版与下载](发布.md) · [变更记录](../CHANGELOG.md) · [项目路线图](../ROADMAP.md)

## 项目结构

| 目录 | 职责 |
| --- | --- |
| [mt-core](../crates/mt-core/) | 领域模型、查询编译、公式与校验 |
| [mt-db](../crates/mt-db/) | PostgreSQL 连接池、迁移和数据访问 |
| [mt-auth](../crates/mt-auth/) | 会话、令牌和权限判定 |
| [mt-api](../crates/mt-api/) | HTTP 路由、接口处理和 OpenAPI |
| [mt-storage](../crates/mt-storage/) | 本地文件和 S3 兼容对象存储 |
| [mt-flow](../crates/mt-flow/) | 自动化节点的数据处理和模型调用 |
| [mt-notify](../crates/mt-notify/) | 邮件、群机器人和设备推送 |
| [mt-worker](../crates/mt-worker/) | 与服务同进程运行的后台任务 |
| [mt-server](../crates/mt-server/) | 服务入口、启动配置和静态文件托管 |
| [web](../web/README.md) | React、Ant Design 和 Vite 前端，包含预览和日报 |
| [migrations](../migrations/) 和 [.sqlx](../.sqlx/README.md) | 编译时嵌入的迁移脚本及查询离线缓存 |

## 接口

服务的 `GET /healthz` 仅检查进程，`GET /readyz` 同时检查数据库连接池与实例状态。业务接口以 `/api/v1` 为前缀。脚本可以在「账号设置 → 个人令牌」创建令牌，使用 `Authorization: Bearer <token>` 请求。请妥善保管令牌。

可通过 `GET /api/v1/bases/{id}/openapi.json` 获取指定 Base 的 OpenAPI 描述。接口的字段、错误和权限约定按主题整理如下。

| 合同 | 内容 |
| --- | --- |
| [M1](API-M1.md) | Base、表、字段、视图、记录读写、筛选、排序和分页 |
| [M2](API-M2.md) | 视图配置、表单分享、分组汇总和仪表盘 |
| [M3](API-M3.md) | 变更历史、事件流、出站 Webhook、自动化与站内通知 |
| [M4](API-M4.md) | 首次设置、登录、会话、令牌、权限、协作和评论 |
| [M5](API-M5.md) | 导入导出、附件、回收站、备份和恢复 |
| [M6](API-M6.md) | 按 Base 授权的 MCP 服务和目录登录 |
| [M7](API-M7.md) | 关联、查找、汇总和条件汇总 |
| [M8](API-M8.md) | 字段唯一值与冲突处理 |
| [M9](API-M9.md) | 系统设置、密钥管理、存储迁移与切换 |
| [M10](API-M10.md) | 审计链、校验和锚点 |
| [M11](API-M11.md) | 视图公开链接 |
| [M12](API-M12.md) | 入站 Webhook 触发 |

常规业务接口的错误结构为 `{"error":{"code":"…","message":"…","details":{}}}`。请求体校验失败时，查看 `details.field` 指向的 JSON 路径和对应的原因。完整列表见[错误码定义](../crates/mt-core/src/error.rs)。

使用 Agent 查询或写入记录时，参阅 [mtable MCP Skill](../.agents/skills/mtable-mcp/SKILL.md) 和[连接及调用示例](../.agents/skills/mtable-mcp/references/usage.md)。

## 设计与开发记录

- [业务说明书](业务说明书.md)、[技术方案](技术方案.md)和[页面清单](页面清单.md)介绍业务场景与设计思路。
- [实施方案](实施方案/README.md)按功能回顾开发过程，包括[第 7 至 11 批交付与验证](实施方案/第7至11批交付与验证.md)。[差距清单](差距清单.md)记录各阶段的取舍，部分历史计划已完成。
- [贡献指南](../CONTRIBUTING.md)列出了测试入口，更细的场景与数据准备参见[验证手册](实施方案/验证手册.md)。

### 按功能查找交付记录

| 功能 | 相关记录 |
| --- | --- |
| 表单与日历 | [公开表单品牌与提交后跳转](实施方案/05-通知与公开表单.md#x2-record)、[日历导出为 iCalendar](实施方案/11-导入导出与接口文档.md#x1-record) |
| 视图管理 | [复制视图](实施方案/07-视图配置与可见性.md#v3-record)、[锁定视图配置](实施方案/07-视图配置与可见性.md#v4-record)、[按角色设置可见性](实施方案/07-视图配置与可见性.md#a3-record) |
| 排期与展示 | [甘特任务依赖](实施方案/08-画册甘特与网格.md#v2-record)、[画册封面和卡片](实施方案/08-画册甘特与网格.md#v1-record) |
| 分析与编辑 | [中位数、标准差和极差](实施方案/03-公式与统计.md#p4-record)、[撤销与历史](实施方案/12-撤销与历史.md#c1-record) |
