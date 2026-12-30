/* wire.js —— 交互稿公共壳与视图构建器（线框专用，不是产品代码） */
(function () {
  var W = {};
  var BASE = { name: '家庭经营' };
  var TABLES = [
    { id: 't1', name: '收支流水', c: '#18A058' },
    { id: 't2', name: '预算', c: '#E37318' },
    { id: 't3', name: '任务', c: '#1456F0' },
    { id: 't4', name: '事件', c: '#7B61FF' },
    { id: 't5', name: '成员', c: '#0FB5BF' }
  ];
  var DASH = [{ id: 'd1', name: '家庭看板' }, { id: 'd2', name: '项目进度' }];
  var AUTOS = [{ id: 'a1', name: '到期前 3 天提醒' }, { id: 'a2', name: '记一笔后更新余额' }, { id: 'a3', name: '每月 1 号月结' }];

  function rep(n, f) { var s = ''; for (var i = 0; i < n; i++) s += f(i); return s; }
  W.rep = rep;

  /* ===== 壳：rail 54px + 二级栏 240px + main ===== */
  W.shell = function (o) {
    o = o || {};
    var rail = '<div class="rail"><div class="logo">m</div>'
      + '<a class="ric ' + (o.rail === 'home' ? 'on' : '') + '" href="p02-home.html" title="工作台">⌂</a>'
      + '<a class="ric ' + (o.rail === 'base' ? 'on' : '') + '" title="家庭经营"><span style="color:#1456F0">▦</span></a>'
      + '<a class="ric" title="新建 Base">＋</a><div class="spacer"></div>'
      + '<a class="ric" title="设置">⚙</a><div class="avatar">明</div></div>';
    var side = '<div class="side"><div class="side-head">▦ 家庭经营 <span class="mut">⌄</span></div>'
      + '<div class="side-search">⌕ 搜索表 / 视图 <kbd>⌘K</kbd></div>'
      + '<div class="side-sec"><div class="side-title">表 <span class="add">＋</span></div>'
      + TABLES.map(function (t) { return '<a class="ti ' + (o.table === t.id ? 'on' : '') + '"><i style="background:' + t.c + '">' + t.name[0] + '</i>' + t.name + '<span class="more">⋯</span></a>'; }).join('')
      + '</div><div class="side-sec"><div class="side-title">仪表盘 <span class="add">＋</span></div>'
      + DASH.map(function (d) { return '<a class="ti ' + (o.dash === d.id ? 'on' : '') + '"><i class="i-dash">▤</i>' + d.name + '</a>'; }).join('')
      + '</div><div class="side-sec"><div class="side-title">自动化 <span class="add">＋</span></div>'
      + AUTOS.map(function (a) { return '<a class="ti ' + (o.auto === a.id ? 'on' : '') + '"><i class="i-auto">⚡</i>' + a.name + '</a>'; }).join('')
      + '</div><div class="side-foot"><span>⚙</span> Base 设置</div></div>';
    var frame = document.querySelector('.frame');
    frame.innerHTML = rail + side + '<div class="main"></div>';
    return frame.querySelector('.main');
  };

  /* ===== 设置壳：rail + 220px 设置菜单 + main ===== */
  W.settings = function (o) {
    o = o || {};
    var menu = [['general', '常规'], ['members', '成员与权限'], ['autos', '自动化'], ['hooks', 'Webhook'], ['io', '导入导出'], ['trash', '回收站'], ['danger', '危险区']];
    var rail = '<div class="rail"><div class="logo">m</div><a class="ric" href="p02-home.html" title="工作台">⌂</a><a class="ric on" title="家庭经营"><span style="color:#1456F0">▦</span></a><div class="spacer"></div><div class="avatar">明</div></div>';
    var side = '<div class="sset"><div class="sh">家庭经营</div>'
      + menu.map(function (m) { return '<a class="' + (o.on === m[0] ? 'on' : '') + '" href="' + (m[0] === 'members' ? 'p13-members.html' : m[0] === 'io' || m[0] === 'trash' ? 'p15-base-settings.html' : '#') + '"' + (o.on === m[0] && (m[0] === 'io' || m[0] === 'trash') ? ' data-tab="' + m[0] + '"' : '') + '>' + m[1] + '</a>'; }).join('')
      + '<div class="hr"></div><a href="p03-views.html">← 返回 Base</a></div>';
    var frame = document.querySelector('.frame');
    frame.innerHTML = rail + side + '<div class="main"></div>';
    return frame.querySelector('.main');
  };

  /* ===== 视图切换条 40px / 工具条 36px / 状态条 ===== */
  var VIEWS = [['grid', '▦', '网格'], ['kanban', '▥', '看板'], ['gallery', '▧', '画册'], ['calendar', '▣', '日历'], ['gantt', '▤', '甘特'], ['form', '✎', '表单']];
  W.viewtabs = function (active, table) {
    return '<div class="vtabs"><div class="vt-table"><span class="tchip">' + (table || '任务') + '</span><span class="mut">⌄</span></div>'
      + VIEWS.map(function (v) { return '<a class="vtab ' + (v[0] === active ? 'on' : '') + '" data-view="' + v[0] + '"><i>' + v[1] + '</i>' + v[2] + '</a>'; }).join('')
      + '<a class="vtab plus">＋</a><div class="spacer"></div><span class="lock mut">🔒 协作视图</span><a class="btn">分享</a><span class="mut more">⋯</span></div>';
  };
  W.toolbar = function (o) {
    o = o || {};
    function b(ic, lb, cnt, n, on) { return '<a class="tbtn ' + (on ? 'on' : '') + '">' + ic + ' ' + lb + (cnt ? '<span class="cnt">' + cnt + '</span>' : '') + ' <span class="mut">⌄</span>' + (n ? '<i class="n">' + n + '</i>' : '') + '</a>'; }
    return '<div class="tbar">' + b('▦', '字段', 0, 1) + b('⏳', '筛选', 2, 2, o.filter) + b('⊞', '分组', o.group ? 1 : 0, 3) + b('↕', '排序', 1, 4) + b('◐', '行色', 0, 5)
      + (o.extra || '') + '<div class="tsep"></div><a class="tbtn">⤓ 导出</a><a class="tbtn">⋯</a>'
      + '<div class="spacer"></div><div class="inp tsearch ph">⌕ 搜索 <kbd>⌘F</kbd></div><a class="tbtn">ⓘ</a></div>';
  };
  W.status = function (l, r) { return '<div class="statusbar"><span>' + l + '</span><div class="spacer"></div><span class="mut">' + (r || '默认视图 · 行高 中 · 协作者 <span class="avt" style="background:#E37318">明</span><span class="avt" style="background:#7B61FF">红</span>') + '</span></div>'; };

  /* ===== 任务表样例数据 ===== */
  var ST = { '待办': '#8F959E', '进行中': '#1456F0', '已完成': '#18A058' };
  var PR = { '高': '#D93026', '中': '#E6A23C', '低': '#8F959E' };
  var WHO = { '阿明': '#E37318', '小红': '#7B61FF' };
  var TASKS = [
    ['换厨房水龙头', '进行中', '阿明', '高', '2026-12-14', '房屋维修', 0.6, 1],
    ['交物业费', '待办', '阿明', '高', '2026-12-20', '缴费', 0, 0],
    ['妈妈体检预约', '待办', '小红', '中', '2026-12-18', '健康', 0, 0],
    ['年度保险续费', '已完成', '小红', '高', '2026-12-03', '缴费', 1, 2],
    ['周末大扫除', '待办', '小红', '低', '2026-12-13', '家务', 0, 0],
    ['电动车保养', '进行中', '阿明', '中', '2026-12-16', '交通', 0.3, 0],
    ['圣诞装饰', '待办', '小红', '低', '2026-12-24', '节日', 0, 0],
    ['报税资料整理', '进行中', '阿明', '高', '2026-12-25', '财务', 0.2, 3],
    ['修阳台推拉门', '已完成', '阿明', '中', '2026-12-08', '房屋维修', 1, 1],
    ['买冬季轮胎', '待办', '阿明', '中', '2026-12-22', '交通', 0, 0],
    ['孩子家长会', '待办', '小红', '高', '2026-12-19', '教育', 0, 0],
    ['续订视频会员', '已完成', '小红', '低', '2026-12-02', '娱乐', 1, 0]
  ];
  var COLS = [
    { k: 'name', t: 'text', w: 180, name: '任务' }, { k: 'st', t: 'sel', w: 100, name: '状态', map: ST },
    { k: 'who', t: 'person', w: 100, name: '负责人' }, { k: 'pri', t: 'sel', w: 90, name: '优先级', map: PR },
    { k: 'due', t: 'date', w: 120, name: '截止日期' }, { k: 'proj', t: 'link', w: 100, name: '所属项目' },
    { k: 'prog', t: 'prog', w: 140, name: '进度' }, { k: 'att', t: 'attach', w: 80, name: '附件' }, { k: 'btn', t: 'btn', w: 90, name: '操作' }
  ];
  var TICON = { text: 'Aa', sel: '▣', person: '◯', date: '▤', link: '⇄', prog: '◔', attach: '▹', btn: '▭' };
  function chip(v, color) { return '<span class="chip" style="color:' + color + ';background:' + color + '1A"><i></i>' + v + '</span>'; }
  function prog(v, w) { return '<span class="prog"' + (w ? ' style="width:' + w + 'px"' : '') + '><span class="bar"><i style="width:' + Math.round(v * 100) + '%"></i></span>' + (w ? '' : '<span class="mut">' + Math.round(v * 100) + '%</span>') + '</span>'; }
  var CLS = { prog: 'num', attach: 'num' };
  function cell(c, r) {
    var v = r[COLS.indexOf(c)];
    if (c.t === 'text') return '<b style="font-weight:500">' + v + '</b>';
    if (c.t === 'sel') return chip(v, c.map[v]);
    if (c.t === 'person') return '<span class="row" style="gap:6px;height:22px"><span class="avt" style="background:' + WHO[v] + '">' + v[0] + '</span>' + v + '</span>';
    if (c.t === 'date') return v;
    if (c.t === 'link') return '<span class="link">' + v + '</span>';
    if (c.t === 'prog') return prog(v);
    if (c.t === 'attach') return v ? '<span class="attach">' + rep(Math.min(v, 3), function () { return '<i></i>'; }) + '</span>' : '';
    if (c.t === 'btn') return r[1] === '已完成' ? '<span class="mut">已完成</span>' : '<span class="cellbtn">✓ 完成</span>';
    return v;
  }
  W.grid = function (o) {
    o = o || {};
    var head = '<tr><th class="meta"><input type="checkbox"></th>' + COLS.map(function (c) { return '<th style="width:' + c.w + 'px"><i class="ic">' + TICON[c.t] + '</i>' + c.name + '<span class="more">⋮</span></th>'; }).join('') + '</tr>';
    var body = TASKS.map(function (r, i) {
      var sel = i === o.sel ? ' sel' : '';
      return '<tr class="gridrow' + sel + '"' + (o.edit && i === 2 ? '' : '') + '><td class="meta">' + (i + 1) + '</td>' + COLS.map(function (c, j) { return '<td class="' + (CLS[c.t] || '') + (o.edit && i === o.edit[0] && j === o.edit[1] ? ' edit' : '') + '">' + cell(c, r) + '</td>'; }).join('') + '</tr>';
    }).join('');
    var foot = '<tr class="foot"><td class="meta">Σ</td><td class="mut">12 条</td><td class="mut">进行中 3</td><td></td><td class="mut">高 5</td><td class="mut">最早 12-02</td><td></td><td class="num">平均 41%</td><td class="num">7</td><td></td></tr>';
    var add = '<div class="addrow">＋ 新增记录 <span class="badge" style="margin-left:6px">Tab 到行尾自动新增</span>' + (o.hidden ? '<span class="badge warn">已新增 1 条，被当前筛选隐藏</span>' : '') + '</div>';
    var grp = o.group ? '<tr class="group"><td class="meta">⌄</td><td colspan="9">▾ 进行中 <span class="mut">3 条</span></td></tr>' : '';
    var tw = 80; COLS.forEach(function (c) { tw += c.w; });
    return '<div class="gridwrap"><table class="grid" style="width:' + tw + 'px">' + head + grp + body + foot + '</table>' + add + '</div>';
  };

  /* ===== 看板 ===== */
  W.kanban = function () {
    var gs = ['待办', '进行中', '已完成'];
    return '<div class="kanban">' + gs.map(function (g) {
      var items = TASKS.filter(function (t) { return t[1] === g; });
      return '<div class="kcol"><div class="khead"><span class="dot" style="background:' + ST[g] + '"></span>' + g + '<span class="cnt">' + items.length + '</span><span class="spacer"></span><span class="mut">＋ ⋯</span></div>'
        + items.map(function (t, i) { return '<div class="kcard' + (g === '进行中' && i === 0 ? ' drag' : '') + '"><div class="t">' + t[0] + '</div><div class="m">' + chip(t[3], PR[t[3]]) + '<span class="avt" style="background:' + WHO[t[2]] + '">' + t[2][0] + '</span><span>' + t[4].slice(5) + '</span>' + (t[6] ? prog(t[6], 70) : '') + (t[7] ? '<span>▹ ' + t[7] + '</span>' : '') + '</div></div>'; }).join('')
        + '<div class="kadd">＋ 新建</div></div>';
    }).join('') + '<div class="kcol" style="width:56px;background:transparent"><div class="kadd" style="background:#F0F1F3;border-radius:8px;justify-content:center">＋</div></div></div>';
  };

  /* ===== 日历（2026 年 12 月，周一开头，12-01 是周二；今天 12-09） ===== */
  var EVENTS = { 2: ['续订视频会员|g'], 3: ['年度保险续费|g'], 8: ['修阳台推拉门|g'], 13: ['周末大扫除|o'], 14: ['换厨房水龙头|b'], 16: ['电动车保养|b'], 18: ['妈妈体检预约|b'], 19: ['孩子家长会|b'], 20: ['交物业费|b'], 22: ['买冬季轮胎|b'], 24: ['圣诞装饰|p'], 25: ['报税资料整理|b'] };
  W.calendar = function () {
    var cells = rep(35, function (i) {
      var dec = i >= 1 && i <= 31, label = dec ? i : (i === 0 ? 30 : i - 31);
      return '<div class="day' + (dec ? '' : ' out') + (i === 9 ? ' today' : '') + '"><div class="dn">' + label + '</div>' + (dec ? (EVENTS[i] || []) : []).map(function (e) { var p = e.split('|'); return '<div class="ev ' + p[1] + '">' + p[0] + '</div>'; }).join('') + '</div>';
    });
    return '<div class="cal">' + ['一', '二', '三', '四', '五', '六', '日'].map(function (w) { return '<div class="dow">周' + w + '</div>'; }).join('') + cells + '</div>';
  };

  /* ===== 甘特（2026 年 12 月，日粒度；[名称, 起, 止, 进度, 状态, 前置行]） ===== */
  var GANTT = [['换厨房水龙头', 10, 14, 0.6, '进行中', -1], ['交物业费', 18, 20, 0, '待办', -1], ['妈妈体检预约', 15, 18, 0, '待办', -1], ['年度保险续费', 1, 3, 1, '已完成', -1], ['电动车保养', 12, 16, 0.3, '进行中', 0], ['报税资料整理', 21, 25, 0.2, '进行中', 1], ['买冬季轮胎', 19, 22, 0, '待办', -1]];
  W.gantt = function () {
    var DW = 31, H = GANTT.length * 36;
    var left = '<div class="ghead">任务 <span class="mut">· 7 条</span></div>' + GANTT.map(function (g) { return '<div class="ganttrow"><span class="dot" style="background:' + ST[g[4]] + '"></span>' + g[0] + '</div>'; }).join('');
    var days = rep(31, function (i) { return '<div class="ghead">' + (i + 1) + '</div>'; });
    var grid = rep(31, function (i) { var n = i + 1, wk = n % 7 === 5 || n % 7 === 6; return '<div class="gline' + (wk ? ' wk' : '') + '" style="left:' + (i * DW) + 'px"></div>'; });
    var bars = GANTT.map(function (g, i) {
      var s = '<div class="gbar' + (g[4] === '已完成' ? ' done' : '') + '" style="left:' + ((g[1] - 1) * DW) + 'px;top:' + (i * 36 + 8) + 'px;width:' + ((g[2] - g[1] + 1) * DW) + 'px"><i style="width:' + Math.round(g[3] * 100) + '%"></i></div>';
      if (g[5] >= 0) { var a = GANTT[g[5]], y1 = g[5] * 36 + 18, y2 = i * 36 + 18; s += '<div class="gdep" style="left:' + (a[2] * DW) + 'px;top:' + y1 + 'px;width:' + ((g[1] - 1) * DW - a[2] * DW + 2) + 'px;height:' + (y2 - y1) + 'px"></div>'; }
      return s;
    }).join('');
    return '<div class="gantt"><div class="gleft">' + left + '</div><div class="gright"><div class="gheadrow"><div class="ghead" style="width:' + (31 * DW) + 'px">2026 年 12 月 <span class="spacer"></span><span class="seg" style="margin-right:8px"><a>日</a><a class="on">周</a><a>月</a></span></div></div>'
      + '<div class="gheadrow">' + days + '</div><div class="ggrid" style="width:' + (31 * DW) + 'px;height:' + H + 'px">' + grid + bars + '</div></div></div>';
  };

  /* ===== 表单：填写态 / 编辑态 ===== */
  var QF = [['任务名称', 'text', 1, '一句话说清要做什么'], ['状态', 'sel', 0], ['负责人', 'person', 0], ['优先级', 'sel', 0], ['截止日期', 'date', 0], ['所属项目', 'link', 0], ['备注', 'longtext', 0]];
  var INP = { text: '<div class="inp w big ph">请输入</div>', sel: '<div class="inp w big ph">请选择 <span class="spacer"></span>⌄</div>', person: '<div class="inp w big ph">请选择成员 <span class="spacer"></span>⌄</div>', date: '<div class="inp w big ph">请选择日期 <span class="spacer"></span>▣</div>', link: '<div class="inp w big ph">选择关联记录 <span class="spacer"></span>⌄</div>', longtext: '<div class="inp ph" style="min-height:80px">请输入</div>' };
  function q(f, i) { return '<div class="q" style="position:relative"><div class="ql">' + f[0] + (f[2] ? '<b>*</b>' : '') + '</div>' + INP[f[1]] + (f[3] ? '<div class="qh">' + f[3] + '</div>' : '') + '</div>'; }
  W.formCard = function (inner) { return '<div class="formwrap"><div class="formcard"><div class="formcover"></div><div class="formbody"><h2>新增任务</h2><div class="mut" style="margin-bottom:20px">家庭事务 · 每周五整理一次，周末前把下周的事排进来</div>' + inner + '</div></div></div>'; };
  W.formPublic = function () { return W.formCard(QF.map(q).join('') + '<div class="row"><a class="btn pri big">提交</a><span class="mut">提交后可再填一份 · 不需要登录</span></div><div class="hr"></div><div class="mut" style="text-align:center">由 mtable 提供支持</div>'); };
  W.formBuilder = function () {
    var preview = '<div class="formwrap" style="padding:16px;background:var(--bg);min-height:100%"><div class="formcard" style="width:560px">' + QF.map(function (f, i) { return '<div style="outline:1.5px dashed ' + (i === 0 ? '#1456F0' : '#C9A961') + ';outline-offset:4px;border-radius:6px;position:relative">' + (i === 0 ? '<span class="badge blue" style="position:absolute;top:-10px;left:8px">已选中</span>' : '') + q(f, i) + '</div>'; }).join('') + '<a class="btn pri big" style="pointer-events:none">提交</a></div></div>';
    var rows = QF.map(function (f, i) { return '<div class="fldrow' + (i === 0 ? ' on' : '') + '"><span class="grip">⋮⋮</span><span class="badge">Aa</span>' + f[0] + '<span class="spacer"></span>' + (f[2] ? '<span class="badge ok">必填</span>' : '') + '<span class="mut">👁</span></div>'; }).join('');
    var panel = '<div class="wconf"><div class="dr-h">表单设置</div><div class="tabs"><a class="on">字段</a><a>样式</a><a>提交后</a></div><div class="dr-b">'
      + '<div class="fieldlist">' + rows + '</div><a class="btn" style="width:100%;justify-content:center">＋ 添加字段</a>'
      + '<div class="hr"></div><div class="fldrow on" style="display:block"><b>任务名称</b><div class="mut" style="margin:6px 0">字段说明</div><div class="inp w">一句话说清要做什么</div><div class="row" style="margin-top:10px"><span class="switch on"></span>必填</div></div>'
      + '</div><div class="dr-f"><a class="btn">取消</a><a class="btn pri">保存</a></div></div>';
    return '<div style="display:flex;flex:1;min-height:0"><div style="flex:1;overflow:auto;min-width:0">' + preview + '</div>' + panel + '</div>';
  };

  /* ===== 图表（纯 CSS/SVG 占位） ===== */
  W.bars = function (labels, vals, colors) {
    var max = Math.max.apply(null, vals);
    return '<div class="bars">' + labels.map(function (l, i) { return '<div class="b"><i class="' + (colors ? colors[i] : '') + '" style="height:' + Math.round(vals[i] / max * 100) + '%"></i>' + l + '</div>'; }).join('') + '</div>';
  };
  W.hbars = function (rows) {
    var max = Math.max.apply(null, rows.map(function (r) { return r[1]; }));
    return '<div class="hbars">' + rows.map(function (r) { return '<div class="hb"><span class="nm">' + r[0] + '</span><span class="bar"><i style="width:' + Math.round(r[1] / max * 100) + '%"></i></span><span style="width:40px;text-align:right">' + r[1] + '</span></div>'; }).join('') + '</div>';
  };
  W.line = function (vals, labels) {
    var w = 300, h = 90, max = Math.max.apply(null, vals), min = Math.min.apply(null, vals);
    var pts = vals.map(function (v, i) { var x = i * (w / (vals.length - 1)), y = h - 8 - (v - min) / ((max - min) || 1) * (h - 20); return x.toFixed(1) + ',' + y.toFixed(1); }).join(' ');
    var xl = labels ? '<div class="row" style="justify-content:space-between;font-size:11px;color:var(--text-3);height:16px">' + labels.map(function (l) { return '<span>' + l + '</span>'; }).join('') + '</div>' : '';
    return '<div style="display:flex;flex-direction:column;height:100%"><div class="grow" style="min-height:0"><svg viewBox="0 0 300 90" preserveAspectRatio="none" style="width:100%;height:100%;display:block"><polyline fill="rgba(20,86,240,.08)" stroke="none" points="0,90 ' + pts + ' 300,90"/><polyline fill="none" stroke="#1456F0" stroke-width="2" points="' + pts + '"/></svg></div>' + xl + '</div>';
  };
  W.donut = function (parts) {
    var total = 0; parts.forEach(function (p) { total += p[1]; });
    var C = 2 * Math.PI * 40, off = 0, segs = parts.map(function (p) { var len = p[1] / total * C, s = '<circle r="40" cx="60" cy="60" fill="none" stroke="' + p[2] + '" stroke-width="20" stroke-dasharray="' + len + ' ' + (C - len) + '" stroke-dashoffset="' + (-off) + '"/>'; off += len; return s; }).join('');
    return '<svg viewBox="0 0 120 120" style="width:100%;height:100%;display:block"><g transform="rotate(-90 60 60)">' + segs + '</g></svg>';
  };
  W.wg = function (span, rows, title, inner, cls) { return '<div class="wg ' + (cls || '') + '" style="grid-column:span ' + span + ';grid-row:span ' + rows + '"><div class="wt"><span>' + title + '</span><span class="mut">⋯</span></div>' + (cls === 'edit' ? '<div class="hdl"><span class="badge blue">拖动</span><span class="badge blue">配置</span></div>' : '') + inner + '</div>'; };

  /* ===== 通用 tab 切换：a[data-tab] 控制 [data-pane]；a[data-view] 另外联动说明面板 section[data-notes] ===== */
  document.addEventListener('click', function (e) {
    var t = e.target.closest('[data-tab],[data-view]');
    if (!t) return;
    var scope = t.closest('[data-scope]') || document;
    var v = t.getAttribute('data-tab') || t.getAttribute('data-view');
    var tabs = scope.querySelectorAll('[data-tab],[data-view]');
    Array.prototype.forEach.call(tabs, function (x) { if (x.parentElement === t.parentElement) x.classList.toggle('on', x === t); });
    Array.prototype.forEach.call(scope.querySelectorAll('[data-pane]'), function (p) { p.hidden = p.getAttribute('data-pane') !== v; });
    if (t.hasAttribute('data-view')) Array.prototype.forEach.call(document.querySelectorAll('[data-notes]'), function (s) { s.hidden = s.getAttribute('data-notes') !== v; });
  });
  /* 支持 #tab=kanban 直达某个 tab / 视图（线框评审用） */
  document.addEventListener('DOMContentLoaded', function () {
    var m = /[?&]?tab=([a-z-]+)/.exec(location.hash + location.search);
    if (m) { var t = document.querySelector('[data-view="' + m[1] + '"],[data-tab="' + m[1] + '"]'); if (t) t.click(); }
  });
  window.W = W;
})();
