//! 空间角色（合同 docs/API-M4.md §0.2）。一个部署目前只有一个空间，角色挂在成员上。
//!
//! 枚举顺序即权限高低（Viewer 最低），比较直接用 `PartialOrd`：
//! 「至少是 editor」= `role >= Role::Editor`。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer,
    Commenter,
    Editor,
    Admin,
    Owner,
}

impl Role {
    pub const ALL: &'static [Role] = &[
        Role::Viewer,
        Role::Commenter,
        Role::Editor,
        Role::Admin,
        Role::Owner,
    ];

    /// 库里存的、接口上传的字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Viewer => "viewer",
            Role::Commenter => "commenter",
            Role::Editor => "editor",
            Role::Admin => "admin",
            Role::Owner => "owner",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        Role::ALL.iter().copied().find(|r| r.as_str() == s)
    }

    /// 给人看的名字（错误信息、界面）。
    pub fn label(self) -> &'static str {
        match self {
            Role::Viewer => "只读成员",
            Role::Commenter => "评论者",
            Role::Editor => "编辑者",
            Role::Admin => "管理员",
            Role::Owner => "所有者",
        }
    }
}

/// 个人令牌的能力上限：即使本人是 admin / owner，令牌最多按 editor 用（合同 §0.3 第 7 条）。
pub const TOKEN_MAX_ROLE: Role = Role::Editor;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_is_privilege() {
        assert!(Role::Viewer < Role::Commenter);
        assert!(Role::Commenter < Role::Editor);
        assert!(Role::Editor < Role::Admin);
        assert!(Role::Admin < Role::Owner);
        assert!(Role::Owner >= Role::Editor);
    }

    #[test]
    fn strings_round_trip() {
        for r in Role::ALL {
            assert_eq!(Role::parse(r.as_str()), Some(*r));
        }
        assert_eq!(Role::parse("creator"), None);
    }

    #[test]
    fn json_is_lower_case() {
        assert_eq!(serde_json::to_string(&Role::Admin).unwrap(), "\"admin\"");
        assert_eq!(
            serde_json::from_str::<Role>("\"owner\"").unwrap(),
            Role::Owner
        );
    }
}
