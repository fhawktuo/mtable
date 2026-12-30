import type { ReactNode } from 'react';
import { useState } from 'react';
import { RightOutlined } from '@ant-design/icons';

/** 配置工作区中的一组相关设置。 */
export function ConfigSection({ title, description, children, collapsible = false, initiallyOpen = false }: {
  title: string; description?: string; children: ReactNode; collapsible?: boolean; initiallyOpen?: boolean;
}) {
  const [open, setOpen] = useState(initiallyOpen);
  if (collapsible) return <details className="flow-config-section flow-config-collapsible" open={open}
    onToggle={(event) => setOpen(event.currentTarget.open)}>
    <summary className="flow-config-section-header"><RightOutlined /><span>{title}</span></summary>
    <div className="flow-config-section-body">
      {description && <p className="flow-config-description">{description}</p>}{children}
    </div>
  </details>;
  return <section className="flow-config-section">
    <header className="flow-config-section-header">
      <h2>{title}</h2>
      {description && <p>{description}</p>}
    </header>
    <div className="flow-config-section-body">{children}</div>
  </section>;
}
