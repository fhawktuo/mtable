// 在已登录的浏览器页面内运行。预览和生产使用完全相同的无正文撤销请求。
export async function checkUndoContract(evaluate) {
  await evaluate(`(async () => {
    const send = async (method, path, body) => {
      const response = await fetch('/api/v1' + path, {
        method, ...(body ? { body: JSON.stringify(body), headers: { 'content-type': 'application/json' } } : {}),
      });
      if (!response.ok) throw new Error(method + ' ' + path + ' 返回 ' + response.status);
      const result = response.status === 204 ? {} : await response.json();
      return { transaction: response.headers.get('x-mt-transaction-id'), ...result };
    };
    const base = await send('POST', '/bases', { name: '撤销回归 ' + Date.now() });
    try {
      const t = await send('POST', '/bases/' + base.id + '/tables', { name: '工作项', fields: [] });
      const r = await send('POST', '/tables/' + t.id + '/records', { data: { [t.primaryFieldId]: '原值' } });
      const path = '/records/' + r.id;
      const changed = await send('PATCH', path, { data: { [t.primaryFieldId]: '已修改' } });
      if (!changed.transaction) throw new Error('缺少事务 ID');
      const undone = await send('POST', '/transactions/' + changed.transaction + '/undo');
      const saved = await send('GET', path);
      if (undone.transactionId !== changed.transaction || saved.data[t.primaryFieldId] !== '原值') throw new Error('未撤销原事务');
      await send('DELETE', '/tables/' + t.id);
      await send('POST', '/trash/table/' + t.id + '/restore');
      if ((await send('GET', '/tables/' + t.id)).id !== t.id) throw new Error('未恢复到原表');
    } finally {
      await send('DELETE', '/bases/' + base.id);
    }
  })()`);
  console.log('✅ 无正文撤销与恢复均已回读核对');
}
