import { describe, expect, it } from 'vitest';
import { asFileRefs, describeUploadError, fileKind, isFileTypeBlocked, opensInline } from './attachmentModel';
import { ApiError } from '@/api/client';
import type { FileRef } from '@/api/types';
import { cellEquals, FIELD_TYPE_LIST, FIELD_TYPE_LABELS, isImportableType, isReadOnlyType } from '@/shared/fieldMeta';
import { OPERATORS_BY_TYPE } from '@/shared/filterOps';
import { displayText } from '@/shared/format';
import type { Field } from '@/api/types';

const ref = (over: Partial<FileRef> = {}): FileRef => ({ id: 'f1', name: '发票.png', size: 12, mimeType: 'image/png', width: 1, height: 1, uploadedBy: 'u', uploadedAt: '2026-12-11T00:00:00.000Z', ...over });

describe('attachmentModel', () => {
  it('认文件种类、能不能直接看、后缀黑名单', () => {
    expect(fileKind(ref())).toBe('image');
    expect(fileKind(ref({ mimeType: 'application/octet-stream', name: '合同.pdf' }))).toBe('pdf');
    expect(fileKind(ref({ mimeType: 'application/octet-stream', name: '账.xlsx' }))).toBe('office');
    expect(fileKind(ref({ mimeType: 'application/zip', name: 'a.zip' }))).toBe('archive');
    expect(opensInline(ref({ mimeType: 'text/plain', name: 'a.txt' }))).toBe(false);
    expect(isFileTypeBlocked('setup.EXE')).toBe(true);
    expect(isFileTypeBlocked('page.html')).toBe(true);
    expect(isFileTypeBlocked('photo.jpeg')).toBe(false);
  });

  it('单元格值转清单、上传错误说人话', () => {
    expect(asFileRefs(null)).toBeNull();
    expect(asFileRefs([])).toBeNull();
    expect(asFileRefs(['a', { id: 'x' }])).toBeNull();
    expect(asFileRefs([ref(), { id: 'x' }])).toHaveLength(1);
    const file = new File(['abc'], 'a.png', { type: 'image/png' });
    expect(describeUploadError(new ApiError(413, 'FILE_TOO_LARGE', 'x'), file)).toContain('超过单个文件的上限');
    expect(describeUploadError(new ApiError(415, 'FILE_TYPE_BLOCKED', 'x'), file)).toContain('不能当附件');
    expect(describeUploadError(new ApiError(422, 'ATTACHMENT_LIMIT_EXCEEDED', 'x'), file)).toContain('20 个');
    expect(describeUploadError(new ApiError(0, 'NETWORK_ERROR', 'x'), file)).toContain('没传上去');
    expect(describeUploadError(new Error('服务端炸了'), file)).toBe('a.png：服务端炸了');
  });
});

describe('attachment 字段类型', () => {
  const field = { id: 'fa', tableId: 't', name: '票据', type: 'attachment', options: null, isPrimary: false, isRequired: false, isUnique: false, defaultValue: null, description: null, position: 1, createdAt: '', updatedAt: '' } as unknown as Field;

  it('在类型表里、有标签、不算只读但不可导入、不可筛选', () => {
    expect(FIELD_TYPE_LIST).toContain('attachment');
    expect(FIELD_TYPE_LABELS.attachment).toBe('附件');
    expect(isReadOnlyType('attachment')).toBe(false);
    expect(isImportableType('attachment')).toBe(false);
    expect(isImportableType('singleLineText')).toBe(true);
    expect(OPERATORS_BY_TYPE.attachment).toEqual([]);
    expect(OPERATORS_BY_TYPE.button).toEqual([]);
  });

  it('displayText 写文件名；cellEquals 按 id 比清单', () => {
    expect(displayText(field, [ref(), ref({ id: 'f2', name: '合同.pdf' })], 'Asia/Shanghai')).toBe('发票.png, 合同.pdf');
    expect(displayText(field, null, 'Asia/Shanghai')).toBe('');
    expect(cellEquals([ref()], [{ ...ref(), name: '改名了' }])).toBe(true);
    expect(cellEquals([ref()], [ref({ id: 'f2' })])).toBe(false);
    expect(cellEquals(null, null)).toBe(true);
  });
});
