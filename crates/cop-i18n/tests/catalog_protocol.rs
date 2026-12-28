use std::borrow::Cow;

use cop_i18n::{set_current_locale, t, Locale, PluralCount, RenderError};

#[test]
fn renders_catalog_calls_with_explicit_locale_and_named_arguments() -> Result<(), RenderError> {
    set_current_locale(Locale::en_us().as_tag());
    let implicit = t!("rule.module_file_layout")?;
    let explicit = t!(name: "rule.module_file_layout", locale: Locale::zh_cn())?;
    assert!(matches!(
        implicit,
        Cow::Borrowed("Submodule entry files must not use the mod.rs layout")
    ));
    assert!(matches!(
        explicit,
        Cow::Borrowed("子模块入口文件不能使用 mod.rs 布局")
    ));

    let invalid = t!(name: "locale.invalid_cli", args: { locale: "fr-CA" })?;
    assert!(matches!(&invalid, Cow::Owned(_)));
    assert_eq!(invalid, "Invalid --locale value: fr-CA");
    let declaration = t!(name: "rule.declaration_before_use", args: { name: "Thing" })?;
    assert_eq!(
        declaration,
        "Name Thing is referenced before its declaration"
    );
    for (count, expected) in [
        (
            0,
            "Adjacent definitions require 3 blank lines; found 0 blank lines",
        ),
        (
            1,
            "Adjacent definitions require 3 blank lines; found 1 blank line",
        ),
        (
            2,
            "Adjacent definitions require 3 blank lines; found 2 blank lines",
        ),
    ] {
        let message =
            t!(name: "rule.item_spacing", args: { actual: PluralCount::new(count), expected: 3 })?;
        assert_eq!(message, expected);
    }
    let explicit_with_args = t!(
        name: "rule.item_spacing",
        locale: Locale::zh_cn(),
        args: { actual: PluralCount::new(2), expected: 3 }
    )?;
    assert_eq!(explicit_with_args, "相邻定义之间应有 3 个空行，当前有 2 个");
    Ok(())
}
