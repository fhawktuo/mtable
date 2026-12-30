/**
 * 公式函数注册表（行级公式）：名称、签名、实参个数范围、分类、说明与示例。
 * 与后端 crates/mt-core/src/formula.rs 的 FUNCTIONS 一一对应（那边 35 个，多出的 SUM / AVG / COUNT / DISTINCT
 * 只在聚合公式里有，不在这个抽屉里）。示例用界面上的显示名写法 `[字段名]`，能被 formulaModel 转成 `{uuid}`。
 */
export type FormulaFunctionCategory = 'logical' | 'math' | 'text' | 'date' | 'null';

export interface FormulaFunction {
  /** 大写函数名，与后端一致。 */
  name: string;
  /** 给人看的签名，如 `LEFT(文本, 长度)`。 */
  signature: string;
  /** 实参个数范围（含两端），与后端一致。 */
  minArgs: number;
  maxArgs: number;
  category: FormulaFunctionCategory;
  description: string;
  /** 示例：字段用 `[显示名]` 引用，与抽屉里显示、保存的形态一致。 */
  example: string;
}

export const FORMULA_FUNCTION_CATEGORIES: ReadonlyArray<{
  value: FormulaFunctionCategory;
  label: string;
}> = [
  { value: 'logical', label: '逻辑' },
  { value: 'text', label: '字符串' },
  { value: 'math', label: '数学' },
  { value: 'date', label: '日期' },
  { value: 'null', label: '空值' },
];

export const FORMULA_FUNCTIONS: readonly FormulaFunction[] = [
  {name:'COUNTIF', signature:'COUNTIF([来源名称])', minArgs:0,maxArgs:1,category:'math',description:'统计来源中符合条件的记录数',example:'COUNTIF()'},
  {name:'SUMIF', signature:'SUMIF([来源名称])', minArgs:0,maxArgs:1,category:'math',description:'对来源中符合条件的数值求和',example:'SUMIF()'},
  {name:'AVERAGEIF', signature:'AVERAGEIF([来源名称])', minArgs:0,maxArgs:1,category:'math',description:'对来源中符合条件的非空数值求平均',example:'AVERAGEIF()'},
  // 逻辑
  { name: 'IF', signature: 'IF(条件, 真值, 假值)', minArgs: 3, maxArgs: 3, category: 'logical', description: '条件成立取真值，否则取假值；只计算命中的分支', example: 'IF([金额] > 1000, "大额", "小额")' },
  { name: 'NOT', signature: 'NOT(条件)', minArgs: 1, maxArgs: 1, category: 'logical', description: '条件取反', example: 'NOT([已完成])' },
  { name: 'AND', signature: 'AND(条件, …)', minArgs: 1, maxArgs: 32, category: 'logical', description: '全部成立为真（最多 32 个条件）', example: 'AND([状态] = "进行中", [截止日] < TODAY())' },
  { name: 'OR', signature: 'OR(条件, …)', minArgs: 1, maxArgs: 32, category: 'logical', description: '任一成立为真（最多 32 个条件）', example: 'OR([负责人] = "甲", [负责人] = "乙")' },
  // 字符串
  { name: 'CONCAT', signature: 'CONCAT(值, …)', minArgs: 1, maxArgs: 32, category: 'text', description: '拼接成文本，空值当作空串', example: 'CONCAT([姓], [名])' },
  { name: 'LEN', signature: 'LEN(文本)', minArgs: 1, maxArgs: 1, category: 'text', description: '字符数（按 Unicode 字符计，一个 emoji 算 1 个）', example: 'LEN([标题])' },
  { name: 'LEFT', signature: 'LEFT(文本, 长度)', minArgs: 2, maxArgs: 2, category: 'text', description: '取左边 n 个字符；超过总长返回原文', example: 'LEFT([编码], 3)' },
  { name: 'RIGHT', signature: 'RIGHT(文本, 长度)', minArgs: 2, maxArgs: 2, category: 'text', description: '取右边 n 个字符；超过总长返回原文', example: 'RIGHT([编码], 4)' },
  { name: 'CONTAINS', signature: 'CONTAINS(文本, 子串)', minArgs: 2, maxArgs: 2, category: 'text', description: '是否包含子串，区分大小写', example: 'CONTAINS([标题], "紧急")' },
  { name: 'UPPER', signature: 'UPPER(文本)', minArgs: 1, maxArgs: 1, category: 'text', description: '转成大写', example: 'UPPER([编码])' },
  { name: 'LOWER', signature: 'LOWER(文本)', minArgs: 1, maxArgs: 1, category: 'text', description: '转成小写', example: 'LOWER([邮箱])' },
  { name: 'TRIM', signature: 'TRIM(文本)', minArgs: 1, maxArgs: 1, category: 'text', description: '去掉首尾空白（含制表符）', example: 'TRIM([姓名])' },
  { name: 'SUBSTITUTE', signature: 'SUBSTITUTE(文本, 旧文本, 新文本)', minArgs: 3, maxArgs: 3, category: 'text', description: '替换全部匹配；旧文本不能为空', example: 'SUBSTITUTE([电话], "-", "")' },
  // 数学
  { name: 'ROUND', signature: 'ROUND(数值, 位数)', minArgs: 1, maxArgs: 2, category: 'math', description: '四舍五入到指定位数（-8 到 8），不传位数取整', example: 'ROUND([金额] * 0.13, 2)' },
  { name: 'ABS', signature: 'ABS(数值)', minArgs: 1, maxArgs: 1, category: 'math', description: '绝对值', example: 'ABS([差额])' },
  { name: 'MIN', signature: 'MIN(数值, …)', minArgs: 1, maxArgs: 32, category: 'math', description: '取最小值（最多 32 个）', example: 'MIN([语文], [数学])' },
  { name: 'MAX', signature: 'MAX(数值, …)', minArgs: 1, maxArgs: 32, category: 'math', description: '取最大值（最多 32 个）', example: 'MAX([语文], [数学])' },
  { name: 'FLOOR', signature: 'FLOOR(数值)', minArgs: 1, maxArgs: 1, category: 'math', description: '向下取整', example: 'FLOOR([均价])' },
  { name: 'CEILING', signature: 'CEILING(数值)', minArgs: 1, maxArgs: 1, category: 'math', description: '向上取整', example: 'CEILING([均价])' },
  { name: 'MOD', signature: 'MOD(被除数, 除数)', minArgs: 2, maxArgs: 2, category: 'math', description: '求余，符号跟除数：MOD(-3, 2) = 1', example: 'MOD([序号], 7)' },
  { name: 'POWER', signature: 'POWER(底数, 指数)', minArgs: 2, maxArgs: 2, category: 'math', description: '乘方；负数不能开非整数次幂', example: 'POWER([边长], 2)' },
  // 日期
  { name: 'TODAY', signature: 'TODAY()', minArgs: 0, maxArgs: 0, category: 'date', description: '今天的日期（按当前时区）', example: 'TODAY()' },
  { name: 'DAYS', signature: 'DAYS(日期1, 日期2)', minArgs: 2, maxArgs: 2, category: 'date', description: '日期1 减 日期2 的天数', example: 'DAYS(TODAY(), [截止日])' },
  { name: 'YEAR', signature: 'YEAR(日期)', minArgs: 1, maxArgs: 1, category: 'date', description: '年份', example: 'YEAR([签约日])' },
  { name: 'MONTH', signature: 'MONTH(日期)', minArgs: 1, maxArgs: 1, category: 'date', description: '月份（1 到 12）', example: 'MONTH([签约日])' },
  { name: 'DAY', signature: 'DAY(日期)', minArgs: 1, maxArgs: 1, category: 'date', description: '当月第几天', example: 'DAY([签约日])' },
  { name: 'WEEKDAY', signature: 'WEEKDAY(日期)', minArgs: 1, maxArgs: 1, category: 'date', description: '星期几：周一 = 1 … 周日 = 7', example: 'WEEKDAY([签约日])' },
  { name: 'EOMONTH', signature: 'EOMONTH(日期, 月数)', minArgs: 2, maxArgs: 2, category: 'date', description: '偏移 n 个月后的月末（n 可为负）', example: 'EOMONTH([起租日], 1)' },
  { name: 'DATEADD', signature: 'DATEADD(日期, 数量, 单位)', minArgs: 3, maxArgs: 3, category: 'date', description: '偏移后的日期，单位 day / week / month / year；目标日不存在时取当月最后一天', example: 'DATEADD([起租日], 1, "year")' },
  // 空值
  { name: 'ISBLANK', signature: 'ISBLANK(值)', minArgs: 1, maxArgs: 1, category: 'null', description: '空值或空串为真；0 和 false 为假', example: 'ISBLANK([备注])' },
  { name: 'COALESCE', signature: 'COALESCE(值, …)', minArgs: 1, maxArgs: 32, category: 'null', description: '取第一个非空值（最多 32 个），全空为空；后面的参数只在需要时计算', example: 'COALESCE([手机], [电话], "未填")' },
];

/** 「本月」样例：跨年的同一个月不算（固定展示在函数参考顶部）。 */
export const FORMULA_THIS_MONTH_SAMPLE = 'AND(YEAR([日期])=YEAR(TODAY()),MONTH([日期])=MONTH(TODAY()))';

/** 某个分类下的函数（按注册表顺序）。 */
export function formulaFunctionsIn(category: FormulaFunctionCategory): readonly FormulaFunction[] {
  return FORMULA_FUNCTIONS.filter((f) => f.category === category);
}

/** 插入到文本框的内容：有参数的函数把光标放进括号里，没有参数的直接补全。 */
export function formulaInsertion(fn: Pick<FormulaFunction, 'name' | 'maxArgs'>): { text: string; caret: number } {
  const text = `${fn.name}()`;
  return { text, caret: fn.maxArgs > 0 ? fn.name.length + 1 : text.length };
}
