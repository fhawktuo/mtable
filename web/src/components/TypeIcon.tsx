import type { ReactNode } from 'react';
import {
  AlignLeftOutlined, CalculatorOutlined, CalendarOutlined, CheckSquareOutlined, ClockCircleOutlined, FieldNumberOutlined,
  FieldTimeOutlined, FontSizeOutlined, LinkOutlined, NumberOutlined, SyncOutlined, TagOutlined, TagsOutlined, ThunderboltOutlined,
  PaperClipOutlined, TeamOutlined, UserAddOutlined, UserSwitchOutlined,
} from '@ant-design/icons';
import type { FieldType } from '@/api/types';
import { cn } from '@/shared/cn';

const ICONS: Record<FieldType, ReactNode> = {
  singleLineText: <FontSizeOutlined />,
  longText: <AlignLeftOutlined />,
  number: <NumberOutlined />,
  autoNumber: <FieldNumberOutlined />,
  singleSelect: <TagOutlined />,
  multiSelect: <TagsOutlined />,
  checkbox: <CheckSquareOutlined />,
  date: <CalendarOutlined />,
  dateTime: <ClockCircleOutlined />,
  createdAt: <FieldTimeOutlined />,
  updatedAt: <SyncOutlined />,
  button: <ThunderboltOutlined />,
  attachment: <PaperClipOutlined />,
  collaborator: <TeamOutlined />, createdBy: <UserAddOutlined />, updatedBy: <UserSwitchOutlined />,
  link: <LinkOutlined />,
  rollup: <CalculatorOutlined />,
  conditionalRollup: <CalculatorOutlined />,
  formula: <CalculatorOutlined />,
};

export function TypeIcon({ type, className }: { type: FieldType; className?: string }) {
  return <span className={cn('inline-flex items-center justify-center text-text-3 [&_svg]:text-[13px]', className)}>{ICONS[type]}</span>;
}
