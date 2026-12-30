import { useNavigate } from 'react-router';
import { Button } from 'antd';
import { LogoutOutlined } from '@ant-design/icons';
import { errorMessage } from '@/api/client';
import { useAuthStore } from '@/store/auth';

/** 退出登录：清会话 Cookie + 本地登录态，回登录页 */
export function LogoutButton({ size = 'small', type = 'link' }: { size?: 'small' | 'middle'; type?: 'link' | 'default' }) {
  const navigate = useNavigate();
  const logout = useAuthStore((s) => s.logout);
  return (
    <Button
      size={size}
      type={type}
      icon={<LogoutOutlined />}
      onClick={() => {
        void logout()
          .then(() => navigate('/login', { replace: true }))
          .catch((err) => errorMessage(err));
      }}
    >
      退出登录
    </Button>
  );
}
