import { Link } from 'react-router';
import { cn } from '@/shared/cn';

interface SettingsNavItem {
  key: string;
  label: string;
  to: string;
  invalid?: boolean;
}

export function SettingsNavigation({ items, active }: { items: SettingsNavItem[]; active: string }) {
  return (
    <nav className="mt-settings-nav" aria-label="设置页签">
      {items.map((item) => (
        <Link
          key={item.key}
          to={item.to}
          className={cn(
            'rounded-md px-3 py-2 text-sm text-left',
            active === item.key ? 'bg-primary-weak text-primary font-medium' : 'text-text-2 hover:bg-panel-3 hover:text-text',
          )}
          aria-current={active === item.key ? 'page' : undefined}
          data-settings-tab={item.key}
        >
          {item.label}
          {item.invalid && <span className="ml-2 text-danger" aria-label="有校验错误">●</span>}
        </Link>
      ))}
    </nav>
  );
}
