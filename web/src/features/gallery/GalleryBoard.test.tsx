import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Field, RecordItem } from '@/api';
import type { FileRef } from '@/api/types';
import { GalleryCard } from './GalleryBoard';

const primary: Field = {
  id: 'title', tableId: 't1', name: '标题', type: 'singleLineText', options: null, isPrimary: true,
  isRequired: true, isUnique: false, defaultValue: null, description: null, position: 1, createdAt: '', updatedAt: '',
};
const cover: Field = {
  id: 'photos', tableId: 't1', name: '照片', type: 'attachment', options: null, isPrimary: false,
  isRequired: false, isUnique: false, defaultValue: null, description: null, position: 2, createdAt: '', updatedAt: '',
};
const image: FileRef = {
  id: 'f-photo', name: 'photo.png', size: 20, mimeType: 'image/png', width: 100, height: 80,
  uploadedBy: 'u1', uploadedAt: '2026-12-25T00:00:00.000Z',
};
const record: RecordItem = { id: 'r1', tableId: 't1', version: 1, createdAt: '', updatedAt: '', createdBy: 'u1', updatedBy: 'u1', data: { title: '旅行照片', photos: [image] } };

afterEach(cleanup);

describe('GalleryCard', () => {
  it('点击卡片或按 Enter / Space 打开记录，图片预览点击不打开记录', () => {
    const open = vi.fn();
    render(<GalleryCard record={record} primary={primary} cover={cover} fields={[]} onOpen={open} />);
    const card = screen.getByRole('button', { name: '打开记录：旅行照片' });
    fireEvent.click(card);
    expect(open).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(card, { key: 'Enter' });
    fireEvent.keyDown(card, { key: ' ' });
    expect(open).toHaveBeenCalledTimes(3);
    fireEvent.click(screen.getByAltText('photo.png'));
    expect(open).toHaveBeenCalledTimes(3);
  });

  it('附加字段不会产生第二个空标题', () => {
    render(<GalleryCard record={record} primary={primary} cover={null} fields={[{ ...primary, id: 'other', name: '备注', isPrimary: false }]} onOpen={() => undefined} />);
    expect(screen.queryByText('（空）')).toBeNull();
  });

  it('未配置封面附件时仍展示主字段并作为卡片标题', () => {
    render(<GalleryCard record={record} primary={primary} cover={null} fields={[]} onOpen={() => undefined} />);
    expect(screen.getByText('旅行照片')).not.toBeNull();
    expect(screen.getByText('主字段封面')).not.toBeNull();
  });
});
