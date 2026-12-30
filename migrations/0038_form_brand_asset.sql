-- 0038 · X2 表单品牌图：file 表记下「绑在哪张表单上」（实施方案 05 · X2，合同 docs/API-M2.md §2.6）。
--
-- mt_meta.file  form_view_id：被某个表单视图当作 logo / 横幅的文件指向那个视图。
--                · 绑定中的文件不参与「没人引用就软删」的清理；
--                · 换图或清空槽位时应用把旧文件的 form_view_id 置空，它回到普通未引用文件，宽限期后回收；
--                · 视图被彻底删除时置空（不是级联删文件行——盘上的文件要由清理任务按软删流程处理）。
--                公开读取只认 (表单 token, 槽位, assetId)，且必须与 view_def.config 里记的 assetId 一致，
--                记录附件（attached_record_id 非空）永远不能绑定，也就永远不经这条路径暴露。

ALTER TABLE mt_meta.file
    ADD COLUMN form_view_id uuid REFERENCES mt_meta.view_def(id) ON DELETE SET NULL;

COMMENT ON COLUMN mt_meta.file.form_view_id IS 'X2：作为哪张表单视图的品牌图；为空 = 不是品牌图，或已被替换、等待回收。';

-- 清理任务按视图反查绑定
CREATE INDEX file_form_view_idx ON mt_meta.file (form_view_id) WHERE form_view_id IS NOT NULL;
