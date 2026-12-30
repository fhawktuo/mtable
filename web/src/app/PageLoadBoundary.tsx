import { Component, type ReactNode } from 'react';
import { LoadError } from '@/components/LoadState';

interface Props {
  resetKey: string;
  children: ReactNode;
}
interface State {
  failed: boolean;
  resetKey: string;
}

/** 页面代码加载失败时允许重新加载，导航到其他页面时清除错误。 */
export class PageLoadBoundary extends Component<Props, State> {
  state: State = { failed: false, resetKey: this.props.resetKey };

  static getDerivedStateFromError(): Partial<State> {
    return { failed: true };
  }

  static getDerivedStateFromProps(props: Props, state: State): Partial<State> | null {
    return props.resetKey === state.resetKey ? null : { failed: false, resetKey: props.resetKey };
  }

  render() {
    if (this.state.failed) {
      return <LoadError message="页面暂时无法显示，请重新加载" onRetry={() => window.location.reload()} />;
    }
    return this.props.children;
  }
}
