import { describe, expect, it } from 'vitest';
import { BACKEND_LABEL, storageJobLine, storageJobTitle } from './storageJobsModel';

describe('存储任务的一行话', () => {
  it('迁移 / 清理做完各数各的；失败带原因；进行中数文件', () => {
    expect(storageJobTitle({ jobType: 'storageMigrate' })).toBe('迁移');
    expect(storageJobTitle({ jobType: 'storageCleanup' })).toBe('清理');
    expect(storageJobLine({ jobType: 'storageMigrate', status: 'done', progress: null, error: null, migrated: 12, skipped: 3, failed: 0, bytes: 4096, total: 15, errors: [] })).toBe('拷了 12 个，跳过 3 个 · 4 KB');
    expect(storageJobLine({ jobType: 'storageCleanup', status: 'done', progress: null, error: null, deleted: 5, failed: 1, bytes: 100, total: 6, errors: [] })).toBe('删了 5 个 · 1 个失败 · 100 B');
    expect(storageJobLine({jobType:'storageMigrate',status:'done',error:null,progress:null,failed:1,migrated:0,bytes:0})).toContain('1 个失败');
    expect(storageJobLine({jobType:'storageMigrate',status:'done',error:null,progress:null})).toContain('核对文件');
    expect(storageJobLine({ jobType: 'storageMigrate', status: 'running', progress: { processed: 4, total: 10 }, error: null })).toBe('已处理 4 / 10 个文件');
    expect(storageJobLine({ jobType: 'storageMigrate', status: 'failed', progress: null, error: '连不上' })).toBe('连不上');
    expect(storageJobLine({ jobType: 'storageMigrate', status: 'cancelled', progress: null, error: null })).toBe('已取消');
  });
  it('后端的中文名', () => {
    expect(BACKEND_LABEL.local).toBe('本地目录');
    expect(BACKEND_LABEL.s3).toBe('S3 对象存储');
  });
});
