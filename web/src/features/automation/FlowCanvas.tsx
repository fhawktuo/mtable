import { useEffect, useMemo, useRef, useState, type DragEvent } from 'react';
import {
  Background, Controls, Handle, Position, ReactFlow, ReactFlowProvider, useNodesState, useReactFlow,
  type Connection, type Edge, type Node, type NodeProps, type NodeTypes,
} from '@xyflow/react';
import '@xyflow/react/dist/style.css';
import { App, Button, Input, Select, Tooltip } from 'antd';
import {
  ApiOutlined, BellOutlined, BranchesOutlined, CloudUploadOutlined, CloseOutlined, CompressOutlined, DatabaseOutlined, EditOutlined, ExpandOutlined,
  DeleteColumnOutlined, DeleteOutlined, FileTextOutlined, FilterOutlined, LinkOutlined, MenuFoldOutlined, MenuUnfoldOutlined, PartitionOutlined, RobotOutlined, SearchOutlined,
  SwapOutlined, ThunderboltOutlined,
} from '@ant-design/icons';
import type { AutomationInput, Step, StepType, Table } from '@/api';
import type { ModelConnection } from '@/api/importPlans';
import { newStep } from '@/features/importPlan/planModel';
import { ancestors, compileCanvas, connectCanvas, legacyGraph, TRIGGER_NODE, withInput } from './canvasModel';
import { defaultStep, defaultTrigger, newStepKey, TRIGGER_META, triggerVariables, webhookBodyNames, type DraftIssue } from './automationModel';
import { StepEditor } from './StepEditor';
import { Label, TriggerEditor } from './TriggerEditor';
import { triggerRowKeys } from './dataFlowModel';
import { useElementWidth } from '@/shared/useElementWidth';
import { InlineNameInput } from '@/components/InlineNameInput';
import { ConfigSection } from './ConfigSection';
import './flowCanvas.css';

type PaletteKind = 'trigger' | 'transform' | 'rules' | 'llm' | Exclude<StepType, 'process_data'>;
type Group = 'trigger' | 'process' | 'write' | 'action';
type CanvasData = { title: string; subtitle: string; group: Group; kind: PaletteKind; connected: boolean };
type CanvasNode = Node<CanvasData, 'workflow'>;
const PALETTE: { title: string; items: { kind: PaletteKind; label: string }[] }[] = [
  { title: '触发', items: [{ kind: 'trigger', label: '触发器' }] },
  { title: '处理', items: [
    { kind: 'join_data', label: '数据关联' }, { kind: 'deduplicate', label: '数据去重' },
    { kind: 'filter_data', label: '过滤数据' }, { kind: 'drop_columns', label: '删除列' },
    { kind: 'transform', label: '数据转换' }, { kind: 'rules', label: '规则分类' }, { kind: 'llm', label: 'LLM 分类' },
  ] },
  { title: '操作', items: [
    { kind: 'import_records', label: '导入记录' }, { kind: 'find_records', label: '查询记录' },
    { kind: 'branch', label: '条件分支' }, { kind: 'loop', label: '逐条循环' },
    { kind: 'create_record', label: '新建记录' }, { kind: 'update_record', label: '更新记录' },
    { kind: 'run_automation', label: '调用自动化' }, { kind: 'ai_generate', label: 'AI 生成' }, { kind: 'send_notification', label: '发送通知' }, { kind: 'http_request', label: 'HTTP 请求' },
  ] },
];
const ICONS = {
  trigger: <ThunderboltOutlined />, transform: <SwapOutlined />, rules: <BranchesOutlined />, llm: <RobotOutlined />,
  join_data: <LinkOutlined />, deduplicate: <CompressOutlined />,
  filter_data: <FilterOutlined />, drop_columns: <DeleteColumnOutlined />,
  import_records: <CloudUploadOutlined />, find_records: <SearchOutlined />, create_record: <DatabaseOutlined />,
  branch: <BranchesOutlined />, loop: <PartitionOutlined />,
  update_record: <FileTextOutlined />, run_automation: <ApiOutlined />, ai_generate: <FileTextOutlined />, send_notification: <BellOutlined />, http_request: <ApiOutlined />,
};
const MIME = 'application/x-mtable-automation-node';

function nodeKind(step: Step): PaletteKind {
  return step.type === 'process_data' ? step.config.operations[0]?.type ?? 'transform' : step.type;
}
function group(kind: PaletteKind): Group {
  if (kind === 'trigger') return 'trigger';
  if (kind === 'transform' || kind === 'rules' || kind === 'llm' || kind === 'filter_data' || kind === 'join_data' || kind === 'deduplicate' || kind === 'drop_columns') return 'process';
  return kind === 'import_records' ? 'write' : 'action';
}
function kindLabel(kind: PaletteKind) {
  return PALETTE.flatMap((p) => p.items).find((p) => p.kind === kind)?.label ?? kind;
}

function WorkflowNode({ id, data, selected }: NodeProps<CanvasNode>) {
  return <div className={'flow-node flow-node-' + data.group + (selected ? ' flow-node-selected' : '')}
    data-canvas-node={id} data-canvas-node-title={data.title}>
    {data.group !== 'trigger' && <Handle type="target" position={Position.Left} data-port="input" />}
    <div className="flow-node-icon">{ICONS[data.kind]}</div>
    <div className="min-w-0 flex-1">
      <div className="flow-node-title">{data.title}</div>
      <div className="flow-node-subtitle">{data.subtitle}</div>
    </div>
    {!data.connected && data.group !== 'trigger' && <span className="flow-node-warning" title="尚未连接输入" />}
    <Handle type="source" position={Position.Right} data-port="output" />
  </div>;
}
const NODE_TYPES: NodeTypes = { workflow: WorkflowNode };

function CanvasInner({ baseId, draft, tables, models, onChange, onModels, issue, nextRun, focus }: {
  baseId: string;
  draft: AutomationInput; tables: Table[]; models: ModelConnection[];
  onChange: (draft: AutomationInput) => void; onModels: () => void; issue: DraftIssue | null;
  nextRun: { at: string | null; active: boolean; hasDraft: boolean; stale: boolean } | null;
  /** 外面要求选中某个节点（比如核对页点「定位节点」）；seq 变了就重新选一次 */
  focus?: { key: string; seq: number } | null;
}) {
  const { message, modal } = App.useApp();
  const flow = useReactFlow<CanvasNode>();
  const canvas = useRef<HTMLDivElement>(null);
  const editorWidth = useElementWidth<HTMLDivElement>();
  const [paletteOpen, setPaletteOpen] = useState<boolean | null>(null);
  const showPalette = paletteOpen ?? (editorWidth.width === 0 || editorWidth.width >= 1000);
  const confirming = useRef(false);
  const latestDraft = useRef(draft);
  latestDraft.current = draft;
  const [selected, setSelected] = useState<string | null>(null);
  const [edgeTarget, setEdgeTarget] = useState<string | null>(null);
  const [configOpen, setConfigOpen] = useState(false);
  const [inspectorExpanded, setInspectorExpanded] = useState(false);
  const [renaming, setRenaming] = useState(false);
  const inspectorBody = useRef<HTMLDivElement>(null);
  const pendingFrame = useRef(0);
  const closeInspector = () => { setSelected(null); setConfigOpen(false); setInspectorExpanded(false); setRenaming(false); };
  const selectNode = (key: string) => { setSelected(key); setEdgeTarget(null); setConfigOpen(true); setRenaming(false); };
  const closeConfig = () => {
    setConfigOpen(false);
    setInspectorExpanded(false);
    setRenaming(false);
  };
  useEffect(() => {
    if (!configOpen || !selected) return;
    const frame = requestAnimationFrame(() => {
      const next = requestAnimationFrame(() => {
        const node = flow.getNode(selected);
        if (!node) return;
        const width = node.measured?.width ?? node.width ?? 210;
        const height = node.measured?.height ?? node.height ?? 64;
        const zoom = Math.max(0.85, Math.min(flow.getZoom(), 1.1));
        // 长流程也以选中节点为中心，保持节点文字可读。
        void flow.setCenter(node.position.x + width / 2, node.position.y + height / 2, { zoom, duration: 200 });
      });
      pendingFrame.current = next;
    });
    pendingFrame.current = frame;
    return () => cancelAnimationFrame(pendingFrame.current);
    // 仅在配置区或选中节点变化时调整画布。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [configOpen, selected, inspectorExpanded, editorWidth.width, showPalette, focus]);
  useEffect(() => {
    inspectorBody.current?.scrollTo?.({ top: 0 });
  }, [selected]);
  useEffect(() => {
    if (!focus) return;
    setSelected(focus.key);
    setConfigOpen(true);
    setRenaming(false);
    setInspectorExpanded(false);
    setEdgeTarget(null);
  }, [focus]); // eslint-disable-line react-hooks/exhaustive-deps
  const graph = draft.graph ?? legacyGraph(draft.steps);
  const table = tables.find((t) => t.id === draft.tableId) ?? null;
  const rowFields = triggerRowKeys(draft.trigger, table);
  const fileSample = draft.trigger.type === 'file_uploaded' ? {
    baseId, columns: draft.trigger.config.sampleColumns ?? [],
    onChange: (sampleColumns: string[]) => {
      const current = latestDraft.current;
      if (current.trigger.type === 'file_uploaded')
        onChange({ ...current, trigger: { type: 'file_uploaded', config: { sampleColumns } } });
    },
  } : undefined;
  const selectedStep = draft.steps.find((s) => s.key === selected);
  const makeNodes = (): CanvasNode[] => [
    {
      id: TRIGGER_NODE, type: 'workflow', position: graph.positions[TRIGGER_NODE] ?? { x: 0, y: 80 },
      selected: selected === TRIGGER_NODE,
      data: { title: '触发器', subtitle: TRIGGER_META[draft.trigger.type].label, group: 'trigger', kind: 'trigger', connected: true },
    },
    ...draft.steps.map((step): CanvasNode => {
      const kind = nodeKind(step);
      return {
        id: step.key, type: 'workflow', position: graph.positions[step.key] ?? { x: 0, y: 0 }, selected: selected === step.key,
        data: { title: step.name || kindLabel(kind), subtitle: kindLabel(kind), group: group(kind), kind,
          connected: graph.edges.some((e) => e.target === step.key) },
      };
    }),
  ];
  const [nodes, setNodes, onNodesChange] = useNodesState<CanvasNode>(makeNodes());
  // 保留 React Flow 测量结果，配置和选择变化时同步节点。
  useEffect(() => {
    setNodes((old) => makeNodes().map((n) => ({ ...old.find((o) => o.id === n.id), ...n })));
    // makeNodes 依赖当前草稿和选中项。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [draft, selected, setNodes]);
  const edges: Edge[] = useMemo(() => graph.edges.map((e) => ({
    id: e.target, source: e.source, target: e.target, type: 'smoothstep', selected: e.target === edgeTarget,
  })), [graph.edges, edgeTarget]);
  const sourceName = (key: string) => key === TRIGGER_NODE ? TRIGGER_META[draft.trigger.type].label
    : draft.steps.find((s) => s.key === key)?.name || (() => {
      const s = draft.steps.find((x) => x.key === key);
      return s ? kindLabel(nodeKind(s)) : key;
    })();
  const updateGraph = (next: typeof graph, steps = draft.steps) => onChange({ ...draft, graph: next, steps });
  const connect = (source: string, target: string) => {
    const result = connectCanvas(graph, draft.steps, source, target);
    if (result.error) { message.warning(result.error); return; }
    updateGraph(result.graph, draft.steps.map((s) => s.key === target ? withInput(s, source) : s));
    setEdgeTarget(null);
  };
  const onConnect = (c: Connection) => {
    if (c.source && c.target) connect(c.source, c.target);
  };
  const add = (kind: PaletteKind, position?: { x: number; y: number }) => {
    if (editorWidth.width < 1000) setPaletteOpen(false);
    if (kind === 'trigger') {
      if (position) updateGraph({ ...graph, positions: { ...graph.positions, [TRIGGER_NODE]: position } });
      selectNode(TRIGGER_NODE); return;
    }
    if (draft.steps.length >= 32) { message.warning('最多添加 32 个节点'); return; }
    const processing = kind === 'transform' || kind === 'rules' || kind === 'llm';
    const type: StepType = processing ? 'process_data' : kind;
    const key = newStepKey(draft.steps, type);
    let step = defaultStep(type, draft.tableId, key, type === 'send_notification' ? '新通知' : undefined, table);
    if (step.type === 'process_data' && processing) {
      step = { ...step, config: { ...step.config, operations: [{ ...newStep(kind, models[0]?.id ?? null), id: key }] } };
    }
    const origin = selected ? graph.positions[selected] : undefined;
    const rect = canvas.current?.getBoundingClientRect();
    const center = rect ? flow.screenToFlowPosition({ x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 }) : { x: 0, y: 0 };
    const pos = position ?? (origin ? { x: origin.x + 310, y: origin.y + 90 } : center);
    let next = { ...graph, positions: { ...graph.positions, [key]: pos } };
    let steps = [...draft.steps, step];
    // 点击添加时连接到所选节点，拖入时由用户连接端口。
    if (!position) {
      const from = selected ?? draft.steps.at(-1)?.key ?? TRIGGER_NODE;
      const result = connectCanvas(next, steps, from, key);
      if (!result.error) { next = result.graph; steps = steps.map((s) => s.key === key ? withInput(s, from) : s); }
    }
    updateGraph(next, steps); setSelected(key); setEdgeTarget(null); setRenaming(false); setConfigOpen(!position);
  };
  const drop = (e: DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    const kind = e.dataTransfer.getData(MIME) as PaletteKind;
    if (!PALETTE.some((p) => p.items.some((i) => i.kind === kind))) return;
    add(kind, flow.screenToFlowPosition({ x: e.clientX, y: e.clientY }));
  };
  const removeNode = (key: string) => {
    if (key === TRIGGER_NODE || confirming.current) return;
    confirming.current = true;
    modal.confirm({
      title: '删除这个节点？', content: '与此节点相连的线也会删除。下游节点需要重新连接。',
      okText: '删除', okButtonProps: { danger: true },
      onCancel: () => { confirming.current = false; },
      onOk: () => {
        confirming.current = false;
        const positions = { ...graph.positions }; delete positions[key];
        updateGraph({ positions, edges: graph.edges.filter((e) => e.source !== key && e.target !== key) },
          draft.steps.filter((s) => s.key !== key));
        closeInspector(); setEdgeTarget(null);
      },
    });
  };
  const disconnect = (target: string) => {
    updateGraph({ ...graph, edges: graph.edges.filter((e) => e.target !== target) });
    setEdgeTarget(null);
  };
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Delete' || event.repeat || confirming.current || event.defaultPrevented) return;
      const target = event.target;
      if (target instanceof HTMLElement && target.closest('input, textarea, select, [contenteditable="true"], [role="combobox"], [role="dialog"], .ant-drawer')) return;
      if ([...document.querySelectorAll('.ant-modal-wrap')].some((el) => el.getClientRects().length)) return;
      if (edgeTarget) { event.preventDefault(); disconnect(edgeTarget); }
      else if (selected && selected !== TRIGGER_NODE) { event.preventDefault(); removeNode(selected); }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [selected, edgeTarget, graph, draft, onChange, modal]); // eslint-disable-line react-hooks/exhaustive-deps
  const compiled = compileCanvas(graph, draft.steps);
  const parent = selected ? graph.edges.find((e) => e.target === selected)?.source : undefined;
  const priorKeys = selected ? ancestors(graph, selected) : new Set<string>();
  const prior = (compiled.error ? draft.steps : compiled.steps).filter((s) => priorKeys.has(s.key));
  const selectedIndex = selected ? compiled.steps.findIndex((s) => s.key === selected) : -1;
  const prefix = 'steps[' + selectedIndex + '].config.';
  const stepIssue = issue?.path.startsWith(prefix) ? { path: issue.path.slice(prefix.length), message: issue.message } : null;
  return <div ref={editorWidth.ref} className="flow-editor" data-automation-canvas>
    <aside className={'flow-palette' + (showPalette ? '' : ' flow-palette-collapsed')}>
      <div className="flow-palette-heading"><PartitionOutlined /> <span className="flow-palette-label">节点库</span>
        <Button type="text" size="small" icon={showPalette ? <MenuFoldOutlined /> : <MenuUnfoldOutlined />}
          aria-label={showPalette ? '收起节点库' : '展开节点库'} aria-expanded={showPalette} onClick={() => setPaletteOpen(!showPalette)} />
      </div>
      <div className="flow-palette-items">
        {PALETTE.map((section) => <section key={section.title}>
          <div className="flow-palette-section flow-palette-label">{section.title}</div>
          {section.items.map(({ kind, label }) => <button key={kind} type="button" draggable
            title={'拖入画布或点击添加' + label} data-canvas-palette={kind}
            onDragStart={(e) => { e.dataTransfer.setData(MIME, kind); e.dataTransfer.effectAllowed = 'move'; }}
            onClick={() => add(kind)} className={'flow-palette-item flow-palette-' + group(kind)}>
            <span className="flow-palette-icon">{ICONS[kind]}</span><span className="flow-palette-label">{label}</span>
          </button>)}
        </section>)}
      </div>
    </aside>
    <div className="flow-workspace" ref={canvas} onDragOver={(e) => { e.preventDefault(); e.dataTransfer.dropEffect = 'move'; }} onDrop={drop}>
      <ReactFlow<CanvasNode> nodes={nodes} edges={edges} nodeTypes={NODE_TYPES}
        onNodesChange={onNodesChange} onConnect={onConnect} fitView fitViewOptions={{ padding: 0.25, maxZoom: 1.1 }}
        minZoom={0.15} maxZoom={2} deleteKeyCode={null} connectionRadius={22}
        onNodeDragStop={(_, node) => updateGraph({ ...graph, positions: { ...graph.positions, [node.id]: node.position } })}
        onNodeClick={(_, node) => selectNode(node.id)}
        onEdgeClick={(_, edge) => { closeInspector(); setEdgeTarget(edge.target); }}
        onPaneClick={() => { closeInspector(); setEdgeTarget(null); }}
      >
        <Background gap={20} size={1.2} />
        <Controls showInteractive={false} />
      </ReactFlow>
      {(!configOpen || edgeTarget || compiled.error) && <div className="flow-hint">
        {edgeTarget ? <Button size="small" icon={<LinkOutlined />} onClick={() => disconnect(edgeTarget)}>断开连线</Button>
          : selected ? <Button size="small" type="text" onClick={() => selectNode(selected)}>配置选中节点</Button>
            : <span>点击节点配置 · 拖入节点或连接端口</span>}
        {compiled.error && <span className="text-warning">{compiled.error}</span>}
      </div>}
    </div>
    {configOpen && selected && (selected === TRIGGER_NODE || selectedStep) &&
      <aside className={'flow-inspector' + (inspectorExpanded ? ' flow-inspector-expanded' : '')}
        data-canvas-inspector data-inspector-mode={inspectorExpanded ? 'expanded' : 'panel'}>
        <header className="flow-inspector-header">
          <div className="flow-inspector-heading">
            <span className={'flow-inspector-icon flow-node-' + group(selected === TRIGGER_NODE ? 'trigger' : nodeKind(selectedStep!))}>
              <span className="flow-node-icon">{ICONS[selected === TRIGGER_NODE ? 'trigger' : nodeKind(selectedStep!)]}</span>
            </span>
            <div className="min-w-0">
              <div className="flow-inspector-kicker">{selected === TRIGGER_NODE ? '触发器配置' : kindLabel(nodeKind(selectedStep!)) + ' · 节点配置'}</div>
              <div className="flow-inspector-title-row">
                {renaming && selectedStep ? <InlineNameInput key={selectedStep.key} initialValue={selectedStep.name || kindLabel(nodeKind(selectedStep))}
                  label="节点名称" onCancel={() => setRenaming(false)} onSubmit={(name) => {
                    onChange({ ...draft, steps: draft.steps.map((s) => s.key === selectedStep.key ? { ...s, name } : s) });
                    setRenaming(false);
                  }} /> : <>
                  <div className="flow-inspector-title">{selected === TRIGGER_NODE ? '触发器' : selectedStep?.name || (selectedStep && kindLabel(nodeKind(selectedStep)))}</div>
                  {selectedStep && <Button size="small" type="text" icon={<EditOutlined />} aria-label="重命名节点" onClick={() => setRenaming(true)} />}
                </>}
              </div>
            </div>
          </div>
          <div className="flow-inspector-actions">
            <Tooltip title={inspectorExpanded ? '收起配置' : '展开配置'}>
              <Button type="text" icon={inspectorExpanded ? <CompressOutlined /> : <ExpandOutlined />}
                aria-label={inspectorExpanded ? '收起配置' : '展开配置'} onClick={() => setInspectorExpanded(!inspectorExpanded)} />
            </Tooltip>
            <Tooltip title="关闭配置"><Button type="text" icon={<CloseOutlined />} aria-label="关闭配置" onClick={closeConfig} /></Tooltip>
          </div>
        </header>
        <div className="flow-inspector-body" ref={inspectorBody}>
          <div className="flow-inspector-fields" key={selected}>
            {selected === TRIGGER_NODE ? <>
              <ConfigSection title="触发设置" description="选择触发的表和时机。">
                <div><Label>触发表</Label><Select className="w-full" showSearch optionFilterProp="label" value={draft.tableId}
                  options={tables.map((t) => ({ value: t.id, label: t.name }))}
                  onChange={(id) => {
                    const t = tables.find((x) => x.id === id);
                    if (t) onChange({ ...draft, tableId: id, trigger: draft.trigger.type === 'file_uploaded'
                      ? draft.trigger : defaultTrigger(draft.trigger.type, t) });
                  }} /></div>
                <TriggerEditor trigger={draft.trigger} table={table} fileSample={fileSample} issue={issue?.path.startsWith('trigger') ? issue : null}
                  onChange={(trigger) => onChange({ ...draft, trigger })} nextRun={nextRun} />
              </ConfigSection>
              <ConfigSection title="自动化说明" description="帮助其他成员了解流程用途。" collapsible initiallyOpen={!!draft.description}>
                <Input.TextArea value={draft.description ?? ''} maxLength={500} placeholder="填写说明"
                  onChange={(e) => onChange({ ...draft, description: e.target.value })} />
              </ConfigSection>
            </> : selectedStep && <>
              <StepEditor step={selectedStep} tables={tables} ctxTable={table} prior={prior} issue={stepIssue}
                rowFields={rowFields} fileSample={fileSample}
                models={models} onModels={onModels} connectedSource={parent ? sourceName(parent) : null}
                variables={triggerVariables(draft.trigger).map((v) => v.key.trim())}
                body={webhookBodyNames(draft.trigger)}
                onChange={(next) => onChange({ ...draft, steps: draft.steps.map((s) => s.key === selected ? next : s) })} />
              <div className="flow-config-footer"><Button type="text" danger icon={<DeleteOutlined />} onClick={() => removeNode(selected)}>删除节点</Button></div>
            </>}
          </div>
        </div>
      </aside>}

  </div>;
}

export function FlowCanvas(props: Parameters<typeof CanvasInner>[0]) {
  return <ReactFlowProvider><CanvasInner {...props} /></ReactFlowProvider>;
}
