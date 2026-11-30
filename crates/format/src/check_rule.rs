//! Stable rule names used in checker output and in a note's `check.ignore`.

macro_rules! check_rules {
    ($($variant:ident => $code:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Deserialize, serde::Serialize)]
        pub enum CheckRule {
            $(#[serde(rename = $code)] $variant),+
        }

        impl std::fmt::Display for CheckRule {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(match self { $(Self::$variant => $code),+ })
            }
        }
    };
}

check_rules! {
    DeprecatedLinked => "deprecated-linked",
    FootnoteWithoutSource => "footnote-without-source",
    Frontmatter => "frontmatter",
    InferredUnsupported => "inferred-unsupported",
    LinkOutsideVault => "link-outside-vault",
    LinkFragmentUnresolved => "link-fragment-unresolved",
    LinkUnresolved => "link-unresolved",
    OkfFrontmatterMissing => "okf-frontmatter-missing",
    OkfFrontmatterWarning => "okf-frontmatter-warning",
    OkfReservedType => "okf-reserved-type",
    OkfTypeMissing => "okf-type-missing",
    Stale => "stale",
    Unconfirmed => "unconfirmed",
    Unreadable => "unreadable",
}
