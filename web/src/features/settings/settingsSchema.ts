import type { SettingsDoc } from '@/api/settings';

/**
 * 系统设置页签与字段的一份说明（合同 docs/API-M9 §3）：页面按它画表单，
 * 后端校验按同一路径回报，这里改字段只动一处。
 */

export type SettingsSlug = 'general' | 'storage' | 'ldap' | 'import-export' | 'automation' | 'notifications' | 'models' | 'mcp' | 'retention' | 'audit';

export const SETTINGS_TABS: { slug: SettingsSlug; label: string; description: string }[] = [
  { slug: 'general', label: '通用', description: '时区、上传上限、允许跨站访问的来源。' },
  { slug: 'storage', label: '存储', description: '附件、导入导出文件放哪里。改完立刻生效，新旧文件各自按原来的地方读写。' },
  { slug: 'ldap', label: 'LDAP', description: '用目录账号登录。地址留空 = 不启用。' },
  { slug: 'import-export', label: '导入导出', description: '导入导出的大小、行数与临时文件保留时长。' },
  { slug: 'automation', label: '自动化', description: 'Webhook 投递、自动化执行和实时信号的批量。' },
  { slug: 'notifications', label: '通知渠道', description: '自动化邮件与群机器人连接。' },
  { slug: 'models', label: '模型', description: 'AI 分类、导入方案调用模型时的限制。' },
  { slug: 'mcp', label: 'MCP', description: 'MCP key 调用接口的限流。' },
  { slug: 'retention', label: '保留策略', description: '各类数据留多久（天），到点由后台任务清理。0 = 一直留着（仅限支持的项）。' },
  { slug: 'audit', label: '审计', description: '日志链的完整性：历史被改、被删、链被动过，这里对得出来；还能看写到数据库之外的锚点。' },
];

export type FieldKind = 'text' | 'password' | 'number' | 'switch' | 'select' | 'tags' | 'tz';

export interface FieldDef {
  /** 文档里的路径，例如 storage.s3.bucket */
  path: string;
  label: string;
  hint?: string;
  kind: FieldKind;
  min?: number;
  max?: number;
  step?: number;
  /** 数字字段的显示单位；factor = 1 单位对应文档里的多少（MB → 字节） */
  unit?: string;
  factor?: number;
  options?: { value: string | number | boolean; label: string }[];
  placeholder?: string;
  /** 只在文档满足条件时显示 */
  showIf?: (doc: SettingsDoc) => boolean;
  /** 比较窄的输入框 */
  narrow?: boolean;
}

export interface SectionDef {
  title?: string;
  description?: string;
  /** 整段只在文档满足条件时显示 */
  showIf?: (doc: SettingsDoc) => boolean;
  fields: FieldDef[];
}

/** 密钥字段：GET 回空串，secrets 里说有没有设；PUT 留空 = 保留 */
export const SECRET_PATHS = ['storage.s3.secretAccessKey', 'storage.s3.sessionToken', 'ldap.bindPassword', 'audit.sinks.objectLock.secretAccessKey', 'audit.sinks.dingtalk.secret', 'notifications.smtp.password', 'notifications.dingtalk.webhook', 'notifications.dingtalk.secret', 'notifications.wecom.webhook'] as const;

const isS3 = (d: SettingsDoc) => d.storage.backend === 's3';
const objectLockOn = (d: SettingsDoc) => d.audit.sinks.objectLock.enabled;
const dingtalkOn = (d: SettingsDoc) => d.audit.sinks.dingtalk.enabled;

export const SECTIONS: Record<SettingsSlug, SectionDef[]> = {
  general: [
    {
      title: '空间默认时区',
      description: '新建表、日期字段、自动化计划按它算；用户可以在自己账号里改掉。',
      fields: [{ path: 'general.defaultTz', label: '时区', kind: 'tz', placeholder: 'Asia/Shanghai' }],
    },
    {
      title: '上传',
      fields: [{ path: 'general.maxUploadBytes', label: '单个附件上限', kind: 'number', unit: 'MB', factor: 1_048_576, min: 1, max: 4096, step: 1, hint: '1–4096 MB。' }],
    },
    {
      title: '跨站访问',
      description: '允许哪些来源跨站调用接口（CORS）。一行一个，例如 https://bi.example.com；留空 = 只允许同源。',
      fields: [{ path: 'general.allowedOrigins', label: '允许的来源', kind: 'tags', placeholder: 'https://…' }],
    },
  ],
  storage: [
    {
      title: '后端',
      description: '本地目录（单机）或 S3 兼容对象存储（MinIO、阿里云 OSS、AWS S3 等）。',
      fields: [
        {
          path: 'storage.backend',
          label: '存储后端',
          kind: 'select',
          options: [
            { value: 'local', label: '本地目录' },
            { value: 's3', label: 'S3 兼容对象存储' },
          ],
        },
        { path: 'storage.localDir', label: '本地目录', kind: 'text', placeholder: 'data/storage', showIf: (d) => !isS3(d), hint: '容器里一定给绝对路径。' },
      ],
    },
    {
      title: 'S3',
      showIf: isS3,
      fields: [
        { path: 'storage.s3.endpoint', label: 'Endpoint', kind: 'text', placeholder: 'https://s3.example.com 或 http://minio:9000', hint: '留空 = 用 AWS 官方地址。' },
        { path: 'storage.s3.bucket', label: 'Bucket', kind: 'text' },
        { path: 'storage.s3.region', label: 'Region', kind: 'text', placeholder: 'us-east-1' },
        { path: 'storage.s3.accessKeyId', label: 'Access Key ID', kind: 'text', narrow: true },
        { path: 'storage.s3.secretAccessKey', label: 'Secret Access Key', kind: 'password', narrow: true },
        { path: 'storage.s3.sessionToken', label: 'Session Token', kind: 'password', narrow: true, hint: '临时凭证才需要。' },
        { path: 'storage.s3.pathStyle', label: 'Path style', kind: 'switch', hint: 'MinIO / 自建要开；AWS 默认关。' },
        { path: 'storage.s3.allowHttp', label: '允许 HTTP', kind: 'switch', hint: '端点是 http:// 时必须开。' },
        { path: 'storage.s3.skipTlsVerify', label: '跳过 TLS 证书校验', kind: 'switch', hint: '自签名证书时用。' },
        { path: 'storage.s3.prefix', label: '前缀', kind: 'text', placeholder: 'mtable', hint: '对象键都加在这个前缀下；留空 = bucket 根。' },
        { path: 'storage.s3.partMb', label: '分片大小', kind: 'number', unit: 'MB', min: 5, max: 5120, step: 1, hint: '5–5120 MB，默认 8。' },
      ],
    },
  ],
  ldap: [
    {
      description: '填了地址就启用：登录页会用目录账号校验密码，第一次登录自动建账号。',
      fields: [
        { path: 'ldap.url', label: '目录地址', kind: 'text', placeholder: 'ldap://dc.example:389 或 ldaps://dc.example:636' },
        { path: 'ldap.baseDn', label: '目录搜索基准', kind: 'text', placeholder: 'dc=example,dc=org' },
        { path: 'ldap.bindDn', label: '绑定账号的可分辨名称', kind: 'text', hint: '留空 = 匿名绑定。' },
        { path: 'ldap.bindPassword', label: '绑定密码', kind: 'password', narrow: true },
        { path: 'ldap.userFilter', label: '找用户的过滤器', kind: 'text', hint: '{login} 会替换成用户输入的账号。' },
        { path: 'ldap.attrMail', label: '邮箱属性', kind: 'text', narrow: true },
        { path: 'ldap.attrName', label: '姓名属性', kind: 'text', narrow: true },
        { path: 'ldap.emailDomain', label: '邮箱域名', kind: 'text', placeholder: 'example.com', hint: '目录里没有邮箱属性时，用它拼：账号@域名。' },
        {
          path: 'ldap.defaultRole',
          label: '新账号默认角色',
          kind: 'select',
          options: [
            { value: 'viewer', label: '只读' },
            { value: 'commenter', label: '评论者' },
            { value: 'editor', label: '编辑者' },
            { value: 'admin', label: '管理员' },
          ],
        },
        { path: 'ldap.loginHint', label: '登录页提示', kind: 'text', placeholder: '用公司目录账号登录' },
        { path: 'ldap.startTls', label: 'StartTLS', kind: 'switch' },
        { path: 'ldap.noTlsVerify', label: '跳过 TLS 证书校验', kind: 'switch' },
        { path: 'ldap.timeoutSecs', label: '超时', kind: 'number', unit: '秒', min: 1, max: 60, step: 1 },
      ],
    },
  ],
  'import-export': [
    {
      title: '导入',
      fields: [
        { path: 'importExport.importMaxMb', label: '文件上限', kind: 'number', unit: 'MB', min: 1, max: 4096, step: 1 },
        { path: 'importExport.importMaxRows', label: '最多行数', kind: 'number', min: 1, max: 5_000_000, step: 1000 },
        { path: 'importExport.importSyncRows', label: '同步导入的行数上限', kind: 'number', hint: '不超过这个行数直接同步做完，超过就转后台任务。', min: 1, max: 100_000, step: 1000 },
        { path: 'importExport.importTempHours', label: '临时文件保留', kind: 'number', unit: '小时', min: 1, max: 720, step: 1 },
      ],
    },
    {
      title: '导出',
      fields: [
        { path: 'importExport.exportSyncRows', label: '同步导出的行数上限', kind: 'number', min: 1, max: 100_000, step: 1000 },
        { path: 'importExport.exportMaxRows', label: '最多行数', kind: 'number', min: 1, max: 10_000_000, step: 1000 },
        { path: 'importExport.exportPerView', label: '每个视图同时跑的任务数', kind: 'number', min: 1, max: 10, step: 1 },
        { path: 'importExport.exportFileDays', label: '导出文件保留', kind: 'number', unit: '天', min: 1, max: 90, step: 1 },
      ],
    },
  ],
  automation: [
    {
      fields: [
        { path: 'automation.webhookAllowPrivate', label: '允许推到内网地址', kind: 'switch', hint: 'Webhook 和自动化里发的 HTTP 请求默认不能打到内网 / 本机。' },
        { path: 'automation.drainBatch', label: '实时信号每批最多处理', kind: 'number', min: 1, max: 5000, step: 100 },
        { path: 'automation.deliverBatch', label: 'Webhook 每批投递', kind: 'number', min: 1, max: 200, step: 1 },
        { path: 'automation.runBatch', label: '自动化每批执行', kind: 'number', min: 1, max: 200, step: 1 },
      ],
    },
  ],
  notifications: [
    { title: 'SMTP 邮件', description: '自动化邮件发给指定成员；密码保存为加密密钥，读取时不会返回。', fields: [
      { path: 'notifications.smtp.enabled', label: '启用邮件', kind: 'switch' },
      { path: 'notifications.smtp.host', label: 'SMTP 主机', kind: 'text', showIf: (d) => d.notifications.smtp.enabled },
      { path: 'notifications.smtp.port', label: '端口', kind: 'number', min: 1, max: 65535, showIf: (d) => d.notifications.smtp.enabled },
      { path: 'notifications.smtp.security', label: '传输安全', kind: 'select', options: [{ value: 'start_tls', label: 'STARTTLS' }, { value: 'tls', label: 'TLS' }, { value: 'plain', label: '明文（仅内网）' }], showIf: (d) => d.notifications.smtp.enabled },
      { path: 'notifications.smtp.username', label: '用户名', kind: 'text', showIf: (d) => d.notifications.smtp.enabled },
      { path: 'notifications.smtp.password', label: '密码', kind: 'password', showIf: (d) => d.notifications.smtp.enabled },
      { path: 'notifications.smtp.from', label: '发件人', kind: 'text', placeholder: 'mtable@example.com', showIf: (d) => d.notifications.smtp.enabled },
      { path: 'notifications.smtp.timeoutSecs', label: '连接超时', kind: 'number', min: 1, max: 60, unit: '秒', showIf: (d) => d.notifications.smtp.enabled },
    ] },
    { title: '钉钉群机器人', fields: [
      { path: 'notifications.dingtalk.enabled', label: '启用钉钉', kind: 'switch' },
      { path: 'notifications.dingtalk.webhook', label: 'Webhook', kind: 'password', showIf: (d) => d.notifications.dingtalk.enabled },
      { path: 'notifications.dingtalk.secret', label: '加签密钥', kind: 'password', showIf: (d) => d.notifications.dingtalk.enabled },
    ] },
    { title: '企业微信群机器人', fields: [
      { path: 'notifications.wecom.enabled', label: '启用企业微信', kind: 'switch' },
      { path: 'notifications.wecom.webhook', label: 'Webhook', kind: 'password', showIf: (d) => d.notifications.wecom.enabled },
    ] },
  ],
  models: [
    {
      fields: [
        { path: 'models.allowPrivate', label: '允许调用内网模型', kind: 'switch', hint: '模型连接的地址指向内网 / 本机时需要开。' },
        { path: 'models.llmCallRecord', label: '记录模型分类调用', kind: 'switch', hint: '记录分类结果和用量，不含 AI 单元格生成。关闭后不再新增记录。' },
        { path: 'models.planMaxRows', label: '导入方案最多分析行数', kind: 'number', min: 100, max: 1_000_000, step: 1000 },
        { path: 'models.planMaxLlmCalls', label: '导入方案最多调用模型次数', kind: 'number', min: 1, max: 100_000, step: 100 },
      ],
    },
  ],
  mcp: [{ fields: [{ path: 'mcp.ratePerMin', label: '每个 key 每分钟请求数', kind: 'number', min: 1, max: 10_000, step: 10 }] }],
  retention: [
    {
      fields: [
        { path: 'retention.historyDays', label: '记录修改历史', kind: 'number', unit: '天', min: 1, max: 3650, step: 1 },
        { path: 'retention.eventDays', label: '实时信号日志', kind: 'number', unit: '天', min: 1, max: 365, step: 1 },
        { path: 'retention.deliveryDays', label: 'Webhook 投递记录', kind: 'number', unit: '天', min: 1, max: 365, step: 1 },
        { path: 'retention.runDays', label: '自动化执行记录', kind: 'number', unit: '天', min: 1, max: 365, step: 1 },
        { path: 'retention.notificationDays', label: '站内通知', kind: 'number', unit: '天', min: 1, max: 365, step: 1 },
        { path: 'retention.jobDays', label: '导入导出任务记录', kind: 'number', unit: '天', min: 1, max: 365, step: 1 },
        { path: 'retention.fileOrphanHours', label: '没登记上的孤儿文件', kind: 'number', unit: '小时', min: 1, max: 720, step: 1 },
        { path: 'retention.fileDays', label: '导入 / 导出产生的文件', kind: 'number', unit: '天', min: 1, max: 365, step: 1 },
        { path: 'retention.trashDays', label: '回收站', kind: 'number', unit: '天', min: 1, max: 365, step: 1 },
        { path: 'retention.llmCallDays', label: '模型分类调用记录', kind: 'number', unit: '天', min: 0, max: 3650, step: 1, hint: '0 = 一直留着。' },
        { path: 'retention.mcpCallDays', label: 'MCP 调用记录', kind: 'number', unit: '天', min: 0, max: 3650, step: 1, hint: '0 = 一直留着。' },
      ],
    },
  ],
  audit: [
    {
      title: '锚点节拍',
      description: '链头有变化时，隔多久把所有链头打包成一个锚点写出数据库；没变就不写。',
      fields: [
        { path: 'audit.anchorMinutes', label: '打锚点的间隔', kind: 'number', unit: '分钟', min: 1, max: 1440, step: 1 },
        { path: 'audit.alertMinutes', label: '逾期告警', kind: 'number', unit: '分钟', min: 1, max: 1440, step: 1, hint: '链头变了却超过这么久没有新锚点：审计页亮红条 + 钉钉群告警。' },
      ],
    },
    {
      title: '主锚点 · Object Lock',
      description: 'S3 兼容对象存储里一个开了 Object Lock（compliance）的独立桶，密钥只能 Put / Get。锚点写进去谁都改不了、删不掉，保留期在桶上定。',
      fields: [
        { path: 'audit.sinks.objectLock.enabled', label: '启用', kind: 'switch' },
        { path: 'audit.sinks.objectLock.endpoint', label: 'Endpoint', kind: 'text', placeholder: 'http://minio:9000', hint: '留空 = 用 AWS 官方地址。', showIf: objectLockOn },
        { path: 'audit.sinks.objectLock.bucket', label: 'Bucket', kind: 'text', placeholder: 'mtable-audit', showIf: objectLockOn },
        { path: 'audit.sinks.objectLock.region', label: 'Region', kind: 'text', placeholder: 'us-east-1', showIf: objectLockOn },
        { path: 'audit.sinks.objectLock.accessKeyId', label: 'Access Key ID', kind: 'text', narrow: true, showIf: objectLockOn },
        { path: 'audit.sinks.objectLock.secretAccessKey', label: 'Secret Access Key', kind: 'password', narrow: true, showIf: objectLockOn },
        { path: 'audit.sinks.objectLock.pathStyle', label: 'Path style', kind: 'switch', hint: 'MinIO / 自建要开；AWS 默认关。', showIf: objectLockOn },
        { path: 'audit.sinks.objectLock.allowHttp', label: '允许 HTTP', kind: 'switch', hint: '端点是 http:// 时必须开。', showIf: objectLockOn },
        { path: 'audit.sinks.objectLock.skipTlsVerify', label: '跳过 TLS 证书校验', kind: 'switch', hint: '自签名证书时用。', showIf: objectLockOn },
        { path: 'audit.sinks.objectLock.prefix', label: '前缀', kind: 'text', placeholder: 'mtable', hint: '锚点对象键是 {前缀}/anchors/{序号}.json；留空 = bucket 根。', showIf: objectLockOn },
      ],
    },
    {
      title: '副锚点 · 钉钉审计群',
      description: '每隔一段把最新锚点发到群里（自定义机器人，加签）。人眼可见，是数据库之外的另一份副本。',
      fields: [
        { path: 'audit.sinks.dingtalk.enabled', label: '启用', kind: 'switch' },
        { path: 'audit.witnessMinutes', label: '见证间隔', kind: 'number', unit: '分钟', min: 0, max: 10080, step: 1, hint: '0 = 不发。', showIf: dingtalkOn },
        { path: 'audit.sinks.dingtalk.webhook', label: 'Webhook', kind: 'text', placeholder: 'https://oapi.dingtalk.com/robot/send?access_token=…', showIf: dingtalkOn },
        { path: 'audit.sinks.dingtalk.secret', label: '加签密钥', kind: 'password', narrow: true, hint: '机器人安全设置里的 SEC 开头那串。', showIf: dingtalkOn },
      ],
    },
  ],
};
/** 所有字段（扁平），测试用：每个路径在文档里都得有 */
export const ALL_FIELDS: FieldDef[] = Object.values(SECTIONS).flatMap((s) => s.flatMap((x) => x.fields));

export const SECRET_FIELD_PATHS: readonly string[] = SECRET_PATHS;
