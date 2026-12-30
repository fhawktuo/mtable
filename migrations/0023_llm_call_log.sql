-- LLM 分类调用记录（方案 docs/LLM调用数据与日志方案.md §3.2）：
-- 每一次真正发到模型的调用一行：输入、候选、原话、解析结果、度量、事后修正。
-- 训练数据池，保留期独立（MT_LLM_CALL_RETENTION_DAYS），不随自动化 / 导入运行日志一起清理。
CREATE TABLE mt_meta.llm_call (
    id                 uuid PRIMARY KEY,                      -- UUIDv7，按时间有序
    created_at         timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    -- 来路
    origin             text NOT NULL CHECK (origin IN ('import_plan','automation','automation_retry','connection_test')),
    run_id             uuid,                  -- import_plan_run.id / automation_run.id；连接测试为空
    row_number         bigint,                -- 行号；连接测试为空
    step_id            text,                  -- 导入方案 step.id；自动化为节点 key
    step_name          text,                  -- 自动化节点名；导入方案为空
    output_column      text NOT NULL,         -- 结果写进哪一列
    attempt            smallint NOT NULL DEFAULT 1,   -- 同一行同一列第几次调用（核对页重试 +1）
    base_id            uuid,                  -- 连接测试为空
    actor_id           uuid,                  -- 谁触发的（requested_by / 操作者）
    -- 模型（不存密钥）
    connection_id      uuid NOT NULL,
    model              text NOT NULL,         -- 请求里的 model
    endpoint_host      text NOT NULL,         -- 只存 host[:port]
    response_model     text,                  -- 响应 body.model，有的服务商和请求的不同
    response_id        text,                  -- 响应 body.id，服务商侧排障用
    -- 输入
    input              jsonb NOT NULL,        -- 发送字段 {列名: 值}（出口已有 32 KB 上限）
    instructions       text NOT NULL,         -- 说明；numbered 模式是拼好候选后的完整提示
    candidates         jsonb NOT NULL,        -- [{id,name,path}]；plain 模式 id = name、path = [name]
    prompt_variant     text NOT NULL CHECK (prompt_variant IN ('plain','numbered')),
    prompt_version     smallint NOT NULL DEFAULT 1,   -- system / user 模板文本改了就 +1
    task_key           text NOT NULL,         -- sha256(instructions + 排序后的候选路径)：同一步骤同一候选集 = 同一个 key
    -- 输出
    status             text NOT NULL CHECK (status IN ('success','invalid','http_error','network_error')),
    http_status        integer,
    raw_content        text,                  -- choices/0/message/content 原文，截 4 KB
    category           text,                  -- 解析后最终写进单元格的类别（numbered 模式 = 末级名）
    category_path      jsonb,                 -- numbered 模式的完整路径 [一级, 二级]；plain 模式 = [category]
    error_code         text,                  -- 方案 §3.3 的稳定码
    error              text,                  -- 人话（models.rs 现有文案）
    -- 度量
    latency_ms         integer NOT NULL,      -- 从发出请求到读完响应
    prompt_tokens      integer,               -- 响应 usage 里有才记
    completion_tokens  integer,
    -- 事后修正：训练集质量的关键（§3.5）
    overridden         boolean NOT NULL DEFAULT false,   -- 用户在核对页改了这一格
    final_value        text                               -- 改成了什么
);
CREATE INDEX llm_call_time_idx   ON mt_meta.llm_call (created_at);
CREATE INDEX llm_call_target_idx ON mt_meta.llm_call (run_id, row_number, output_column, attempt);
CREATE INDEX llm_call_task_idx   ON mt_meta.llm_call (task_key, created_at);
COMMENT ON TABLE mt_meta.llm_call IS '每一次真正发到模型的分类调用：输入、候选、原话、解析结果、度量、事后修正。训练数据，保留期独立（MT_LLM_CALL_RETENTION_DAYS）。';
