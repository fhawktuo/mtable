-- MCP 调用审计（方案 docs/LLM调用数据与日志方案.md §4.4）：
-- 外部智能体经 MCP key 每调一次工具一行：谁（key / 创建人）、哪个 Base、哪个工具、成败、耗时。
-- 不记参数值（API-M6 §1.7）。保留期独立（MT_MCP_CALL_RETENTION_DAYS），worker 清理。
CREATE TABLE mt_meta.mcp_call (
    id           uuid PRIMARY KEY,                                        -- UUIDv7，按时间有序
    created_at   timestamptz NOT NULL DEFAULT date_trunc('milliseconds', now()),
    key_id       uuid NOT NULL,                                           -- mcp_token.id
    base_id      uuid NOT NULL,
    user_id      uuid NOT NULL,                                           -- key 的创建人
    tool         text NOT NULL,                                           -- 工具名
    status       text NOT NULL CHECK (status IN ('success','error')),
    code         text,                                                    -- 失败时的错误码
    ms           integer NOT NULL,
    result_bytes integer                                                   -- 成功时应答体大小；失败为空
);
-- key 页「最近调用」按 key 倒序翻；清理按时间
CREATE INDEX mcp_call_key_idx  ON mt_meta.mcp_call (key_id, created_at DESC);
CREATE INDEX mcp_call_time_idx ON mt_meta.mcp_call (created_at);
