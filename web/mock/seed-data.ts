import type { CellValue } from '../src/api/types.js';
import type { ViewType } from '../src/api/types-m2-views.js';
import type { PaletteColorKey } from '../src/theme/palette.js';
import type { FieldSpec } from './db.js';

/** 演示数据：Base「家庭经营」，3 张表（合同 §G）+ 任务表的看板 / 日历 / 甘特 / 表单视图。行按字段名给值，选项 id 在 seed 时生成。 */
type SeedField = FieldSpec;
/** 预置视图：config 里的字段用名字引用（字段 id 在 seed 时才生成，见 db.ts 的 resolveFieldNames） */
export interface SeedView {
  type: ViewType;
  name: string;
  config?: Record<string, unknown>;
}
export interface SeedTable {
  name: string;
  description: string | null;
  primaryFieldName: string;
  primaryFieldType?: 'singleLineText' | 'autoNumber';
  fields: SeedField[];
  rows: Record<string, CellValue>[];
  views?: SeedView[];
}

const choice = (name: string, color: PaletteColorKey | null = null) => ({ name, color });
const createdAt: SeedField = { name: '创建时间', type: 'createdAt' };
const updatedAt: SeedField = { name: '更新时间', type: 'updatedAt' };

const ledger: SeedTable = {
  name: '收支流水',
  description: '家庭日常收支，按笔记录，月末对账',
  primaryFieldName: '摘要',
  fields: [
    { name: '金额', type: 'number', options: { precision: 2 }, isRequired: true, description: '正数；收入/支出看「类型」' },
    { name: '类型', type: 'singleSelect', options: { choices: [choice('收入', 'green'), choice('支出', 'red')] }, isRequired: true },
    { name: '分类', type: 'singleSelect', options: { choices: [choice('工资', 'blue'), choice('餐饮', 'orange'), choice('房贷', 'brown'), choice('交通', 'cyan'), choice('教育', 'purple'), choice('医疗', 'pink'), choice('娱乐', 'yellow'), choice('水电煤', 'teal'), choice('其他', 'gray')] } },
    { name: '标签', type: 'multiSelect', options: { choices: [choice('固定支出', 'gray'), choice('可省', 'green'), choice('报销', 'blue'), choice('家庭', 'purple'), choice('个人', 'pink')] } },
    { name: '日期', type: 'date', isRequired: true },
    { name: '已对账', type: 'checkbox' },
    { name: '备注', type: 'longText' },
    createdAt,
    updatedAt,
  ],
  // 演示分组与列底汇总：按分类分组、金额求和；看板按类型分列、列底金额求和
  views: [
    { type: 'grid', name: '按分类汇总', config: { groupFieldId: '分类', summaries: { 金额: 'sum', 日期: 'count' }, rowHeight: 56 } },
    { type: 'kanban', name: '按类型', config: { groupFieldId: '类型', cardFieldIds: ['分类', '日期', '已对账'], stackFieldId: '金额', stackFn: 'sum' } },
  ],
  rows: [
    { 摘要: '10 月工资', 金额: 18500, 类型: '收入', 分类: '工资', 标签: [], 日期: '2026-10-05', 已对账: true, 备注: '税后' },
    { 摘要: '房贷月供', 金额: 6820, 类型: '支出', 分类: '房贷', 标签: ['固定支出'], 日期: '2026-10-08', 已对账: true, 备注: '商贷 + 公积金' },
    { 摘要: '水电燃气', 金额: 486.5, 类型: '支出', 分类: '水电煤', 标签: ['固定支出'], 日期: '2026-10-10', 已对账: true, 备注: null },
    { 摘要: '周末买菜', 金额: 326.8, 类型: '支出', 分类: '餐饮', 标签: ['家庭'], 日期: '2026-10-11', 已对账: true, 备注: null },
    { 摘要: '孩子兴趣班', 金额: 2400, 类型: '支出', 分类: '教育', 标签: ['家庭', '固定支出'], 日期: '2026-10-12', 已对账: true, 备注: '钢琴课，按季度交' },
    { 摘要: '地铁通勤充值', 金额: 200, 类型: '支出', 分类: '交通', 标签: ['个人'], 日期: '2026-10-13', 已对账: false, 备注: null },
    { 摘要: '外卖', 金额: 58, 类型: '支出', 分类: '餐饮', 标签: ['可省', '个人'], 日期: '2026-10-14', 已对账: false, 备注: null },
    { 摘要: '电影票', 金额: 96, 类型: '支出', 分类: '娱乐', 标签: ['可省', '家庭'], 日期: '2026-10-17', 已对账: false, 备注: '周六下午场' },
    { 摘要: '体检', 金额: 880, 类型: '支出', 分类: '医疗', 标签: ['家庭'], 日期: '2026-10-19', 已对账: true, 备注: null },
    { 摘要: '加油', 金额: 320, 类型: '支出', 分类: '交通', 标签: ['家庭'], 日期: '2026-10-20', 已对账: false, 备注: null },
    { 摘要: '兼职稿费', 金额: 1500, 类型: '收入', 分类: '其他', 标签: ['个人'], 日期: '2026-10-22', 已对账: true, 备注: null },
    { 摘要: '宽带年费', 金额: 780, 类型: '支出', 分类: '水电煤', 标签: ['固定支出'], 日期: '2026-10-25', 已对账: true, 备注: null },
    { 摘要: '11 月工资', 金额: 18500, 类型: '收入', 分类: '工资', 标签: [], 日期: '2026-11-05', 已对账: true, 备注: null },
    { 摘要: '房贷月供', 金额: 6820, 类型: '支出', 分类: '房贷', 标签: ['固定支出'], 日期: '2026-11-08', 已对账: true, 备注: null },
    { 摘要: '水电燃气', 金额: 512.4, 类型: '支出', 分类: '水电煤', 标签: ['固定支出'], 日期: '2026-11-10', 已对账: true, 备注: null },
    { 摘要: '双十一囤纸巾', 金额: 156.9, 类型: '支出', 分类: '其他', 标签: ['可省', '家庭'], 日期: '2026-11-11', 已对账: false, 备注: null },
    { 摘要: '买菜', 金额: 412.3, 类型: '支出', 分类: '餐饮', 标签: ['家庭'], 日期: '2026-11-12', 已对账: true, 备注: null },
    { 摘要: '孩子兴趣班', 金额: 2400, 类型: '支出', 分类: '教育', 标签: ['家庭', '固定支出'], 日期: '2026-11-12', 已对账: true, 备注: null },
    { 摘要: '出差打车', 金额: 286, 类型: '支出', 分类: '交通', 标签: ['报销'], 日期: '2026-11-15', 已对账: true, 备注: '已提交报销' },
    { 摘要: '朋友聚餐', 金额: 380, 类型: '支出', 分类: '餐饮', 标签: ['可省', '个人'], 日期: '2026-11-16', 已对账: false, 备注: null },
    { 摘要: '电动车保养', 金额: 240, 类型: '支出', 分类: '交通', 标签: ['个人'], 日期: '2026-11-18', 已对账: false, 备注: null },
    { 摘要: '保险续费', 金额: 3650, 类型: '支出', 分类: '其他', 标签: ['固定支出', '家庭'], 日期: '2026-11-20', 已对账: true, 备注: '全家意外险' },
    { 摘要: '买冬衣', 金额: 699, 类型: '支出', 分类: '其他', 标签: ['家庭'], 日期: '2026-11-22', 已对账: false, 备注: null },
    { 摘要: '水果', 金额: 128.6, 类型: '支出', 分类: '餐饮', 标签: ['家庭'], 日期: '2026-11-24', 已对账: true, 备注: null },
    { 摘要: '稿费', 金额: 2000, 类型: '收入', 分类: '其他', 标签: ['个人'], 日期: '2026-11-25', 已对账: true, 备注: null },
    { 摘要: '话费充值', 金额: 100, 类型: '支出', 分类: '水电煤', 标签: ['个人'], 日期: '2026-11-27', 已对账: false, 备注: null },
    { 摘要: '健身房月卡', 金额: 299, 类型: '支出', 分类: '娱乐', 标签: ['个人'], 日期: '2026-12-01', 已对账: true, 备注: null },
    { 摘要: '物业费（季度）', 金额: 1350, 类型: '支出', 分类: '房贷', 标签: ['固定支出'], 日期: '2026-12-03', 已对账: true, 备注: '12 月—2 月' },
    { 摘要: '感冒药', 金额: 64.5, 类型: '支出', 分类: '医疗', 标签: ['家庭'], 日期: '2026-12-04', 已对账: false, 备注: null },
    { 摘要: '12 月工资', 金额: 18500, 类型: '收入', 分类: '工资', 标签: [], 日期: '2026-12-05', 已对账: true, 备注: null },
    { 摘要: '餐具', 金额: 239, 类型: '支出', 分类: '其他', 标签: ['可省', '家庭'], 日期: '2026-12-05', 已对账: false, 备注: null },
    { 摘要: '圣诞装饰', 金额: 159, 类型: '支出', 分类: '娱乐', 标签: ['可省', '家庭'], 日期: '2026-12-06', 已对账: false, 备注: null },
    { 摘要: '电费', 金额: 189.3, 类型: '支出', 分类: '水电煤', 标签: ['固定支出'], 日期: '2026-12-07', 已对账: false, 备注: null },
    { 摘要: '房贷月供', 金额: 6820, 类型: '支出', 分类: '房贷', 标签: ['固定支出'], 日期: '2026-12-08', 已对账: true, 备注: null },
    { 摘要: '公交地铁', 金额: 120, 类型: '支出', 分类: '交通', 标签: ['个人'], 日期: '2026-12-08', 已对账: false, 备注: null },
    { 摘要: '买菜', 金额: 289.7, 类型: '支出', 分类: '餐饮', 标签: ['家庭'], 日期: '2026-12-09', 已对账: true, 备注: null },
    { 摘要: '年终奖（预发）', 金额: 12000, 类型: '收入', 分类: '工资', 标签: [], 日期: '2026-12-09', 已对账: true, 备注: null },
    { 摘要: '孩子兴趣班', 金额: 2400, 类型: '支出', 分类: '教育', 标签: ['家庭', '固定支出'], 日期: '2026-12-10', 已对账: false, 备注: null },
  ],
};

const tasks: SeedTable = {
  name: '任务',
  description: '家庭事务清单，周五整理一次',
  primaryFieldName: '标题',
  fields: [
    { name: '状态', type: 'singleSelect', options: { choices: [choice('待办', 'gray'), choice('进行中', 'blue'), choice('阻塞', 'red'), choice('完成', 'green')] }, isRequired: true, defaultValue: '待办' },
    { name: '负责人', type: 'singleSelect', options: { choices: [choice('阿明', 'orange'), choice('小红', 'purple'), choice('两人', 'cyan')] } },
    { name: '开始日', type: 'date', description: '计划开始做的日子' },
    { name: '截止日', type: 'date' },
    { name: '优先级', type: 'singleSelect', options: { choices: [choice('高', 'red'), choice('中', 'yellow'), choice('低', 'gray')] } },
    { name: '提醒', type: 'checkbox' },
    { name: '备注', type: 'longText' },
    createdAt,
    updatedAt,
  ],
  // 预置看板 / 日历 / 甘特 / 表单四个视图（字段用名字引用，seed 时换成 id）
  views: [
    { type: 'kanban', name: '看板', config: { groupFieldId: '状态', cardFieldIds: ['负责人', '优先级', '截止日'] } },
    { type: 'calendar', name: '日历', config: { startFieldId: '截止日', endFieldId: null, displayFieldId: null } },
    { type: 'gantt', name: '甘特', config: { startFieldId: '开始日', endFieldId: '截止日', displayFieldId: null, includeWeekends: true } },
    {
      type: 'form', name: '新建任务',
      config: {
        form: {
          title: '新增任务',
          description: '家庭事务 · 每周五整理一次；填完后会在「任务」表里出现一条待办',
          fields: [
            { fieldId: '标题', label: '任务名称', help: '一句话说清要做什么', required: true },
            { fieldId: '负责人', label: null, help: null, required: false },
            { fieldId: '截止日', label: null, help: null, required: false },
            { fieldId: '优先级', label: null, help: null, required: false },
            { fieldId: '备注', label: null, help: null, required: false },
          ],
          successMessage: '已收到，周五一起过一遍',
          submitAnother: true, closed: false, expiresAt: null,
        },
      },
    },
  ],
  rows: [
    { 标题: '换厨房水龙头', 状态: '进行中', 负责人: '阿明', 开始日: '2026-12-08', 截止日: '2026-12-14', 优先级: '高', 提醒: true, 备注: '水龙头滴水两周了，先拍照给师傅看' },
    { 标题: '交物业费（季度）', 状态: '待办', 负责人: '阿明', 开始日: '2026-12-18', 截止日: '2026-12-20', 优先级: '高', 提醒: true, 备注: '12 月—2 月，一共 1350' },
    { 标题: '妈妈体检预约', 状态: '待办', 负责人: '小红', 开始日: '2026-12-15', 截止日: '2026-12-18', 优先级: '中', 提醒: true, 备注: '周三上午人少' },
    { 标题: '年度保险续费', 状态: '完成', 负责人: '小红', 开始日: '2026-11-30', 截止日: '2026-12-03', 优先级: '高', 提醒: false, 备注: '全家意外险 3650' },
    { 标题: '周末大扫除', 状态: '待办', 负责人: '两人', 开始日: '2026-12-12', 截止日: '2026-12-13', 优先级: '低', 提醒: false, 备注: null },
    { 标题: '电动车保养', 状态: '进行中', 负责人: '阿明', 开始日: '2026-12-10', 截止日: '2026-12-16', 优先级: '中', 提醒: false, 备注: '换刹车片' },
    { 标题: '圣诞装饰', 状态: '待办', 负责人: '小红', 开始日: '2026-12-20', 截止日: '2026-12-24', 优先级: '低', 提醒: false, 备注: '阁楼有去年的彩灯' },
    { 标题: '报税资料整理', 状态: '阻塞', 负责人: '阿明', 开始日: '2026-12-01', 截止日: '2026-12-25', 优先级: '高', 提醒: true, 备注: '等单位开收入证明' },
    { 标题: '修阳台推拉门', 状态: '完成', 负责人: '阿明', 开始日: '2026-12-07', 截止日: '2026-12-08', 优先级: '中', 提醒: false, 备注: null },
    { 标题: '买冬季轮胎', 状态: '待办', 负责人: '阿明', 开始日: '2026-12-21', 截止日: '2026-12-22', 优先级: '中', 提醒: false, 备注: null },
    { 标题: '孩子家长会', 状态: '待办', 负责人: '小红', 开始日: '2026-12-19', 截止日: '2026-12-19', 优先级: '高', 提醒: true, 备注: '周五下午 19:30' },
    { 标题: '续订视频会员', 状态: '完成', 负责人: '小红', 开始日: null, 截止日: '2026-12-02', 优先级: '低', 提醒: false, 备注: null },
    { 标题: '大扫除买清洁剂', 状态: '待办', 负责人: null, 开始日: '2026-12-11', 截止日: '2026-12-12', 优先级: '低', 提醒: false, 备注: null },
    { 标题: '给爷爷奶奶买取暖器', 状态: '进行中', 负责人: '阿明', 开始日: '2026-12-09', 截止日: '2026-12-15', 优先级: '中', 提醒: true, 备注: null },
    { 标题: '预约洗牙', 状态: '待办', 负责人: '两人', 开始日: '2027-01-06', 截止日: '2027-01-08', 优先级: '低', 提醒: false, 备注: '明年 1 月' },
    { 标题: '整理旧衣服捐赠', 状态: '完成', 负责人: '小红', 开始日: '2026-11-24', 截止日: '2026-11-28', 优先级: '低', 提醒: false, 备注: '小区旧衣回收箱' },
    { 标题: '更新家庭应急预案', 状态: '阻塞', 负责人: null, 开始日: null, 截止日: null, 优先级: '中', 提醒: false, 备注: '等消防演练结束后一起改' },
    { 标题: '买年货：坚果礼盒', 状态: '待办', 负责人: '阿明', 开始日: '2027-01-25', 截止日: '2027-02-05', 优先级: '中', 提醒: false, 备注: null },
  ],
};

const members: SeedTable = {
  name: '成员',
  description: '家庭成员与常用联系人（虚构示例）',
  primaryFieldName: '姓名',
  fields: [
    { name: '关系', type: 'singleSelect', options: { choices: [choice('本人', 'blue'), choice('配偶', 'purple'), choice('父母', 'green'), choice('长辈', 'brown'), choice('亲戚', 'orange'), choice('朋友', 'cyan')] }, isRequired: true },
    { name: '生日', type: 'date' },
    { name: '爱好', type: 'multiSelect', options: { choices: [choice('做饭', 'orange'), choice('跑步', 'green'), choice('读书', 'blue'), choice('游戏', 'purple'), choice('旅行', 'cyan'), choice('摄影', 'pink'), choice('钓鱼', 'teal')] } },
    { name: '月度零花钱', type: 'number', options: { precision: 0 } },
    { name: '在职', type: 'checkbox' },
    { name: '联系方式', type: 'singleLineText' },
    createdAt,
    updatedAt,
  ],
  rows: [
    { 姓名: '阿明', 关系: '本人', 生日: '1990-01-01', 爱好: ['跑步', '游戏', '摄影'], 月度零花钱: 1500, 在职: true, 联系方式: '***-****-0001' },
    { 姓名: '小红', 关系: '配偶', 生日: '1992-02-01', 爱好: ['做饭', '读书', '旅行'], 月度零花钱: 1800, 在职: true, 联系方式: '***-****-0002' },
    { 姓名: '阿明爸', 关系: '父母', 生日: '1960-03-01', 爱好: ['钓鱼'], 月度零花钱: 800, 在职: false, 联系方式: null },
    { 姓名: '阿明妈', 关系: '父母', 生日: '1960-04-01', 爱好: ['做饭'], 月度零花钱: 800, 在职: false, 联系方式: null },
    { 姓名: '小红爸', 关系: '父母', 生日: '1965-05-01', 爱好: ['钓鱼', '摄影'], 月度零花钱: 800, 在职: false, 联系方式: null },
    { 姓名: '小红妈', 关系: '父母', 生日: '1965-06-01', 爱好: ['旅行'], 月度零花钱: 800, 在职: false, 联系方式: null },
    { 姓名: '爷爷', 关系: '长辈', 生日: '1940-07-01', 爱好: [], 月度零花钱: 500, 在职: false, 联系方式: null },
    { 姓名: '奶奶', 关系: '长辈', 生日: '1940-08-01', 爱好: ['做饭'], 月度零花钱: 500, 在职: false, 联系方式: null },
    { 姓名: '大伯', 关系: '亲戚', 生日: '1955-09-01', 爱好: ['钓鱼'], 月度零花钱: 0, 在职: false, 联系方式: null },
    { 姓名: '表弟小刚', 关系: '亲戚', 生日: '2000-10-01', 爱好: ['游戏', '跑步'], 月度零花钱: 600, 在职: true, 联系方式: '***-****-0003' },
    { 姓名: '邻居王阿姨', 关系: '朋友', 生日: '1970-11-01', 爱好: ['做饭', '摄影'], 月度零花钱: 0, 在职: false, 联系方式: null },
    { 姓名: '李医生', 关系: '朋友', 生日: '1980-12-01', 爱好: ['读书'], 月度零花钱: 0, 在职: true, 联系方式: '家庭医生' },
  ],
};

export const SEED_BASE = { name: '家庭经营', icon: '🏠', color: 'blue' as PaletteColorKey };
export const SEED_TABLES: SeedTable[] = [ledger, tasks, members];
