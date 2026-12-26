use super::{Control, DefaultValue, SectionSchema, Setting};
/// An editor boolean that only changes how text is drawn, on by default and
/// resolvable per document.
const fn display_toggle(
    id: &'static str,
    name: &'static str,
    help: &'static str,
    aliases: &'static str,
) -> Setting {
    Setting {
        id,
        default: DefaultValue::Bool(true),
        name,
        category: "Editor",
        help,
        aliases,
        control: Control::Bool,
        document: true,
    }
}

pub(crate) const SCHEMA: SectionSchema = SectionSchema {
    title: "Editor",
    validate: Some(validate),
    settings: &[
        Setting {
            id: "editor.auto_closing_brackets",
            default: DefaultValue::Bool(true),
            name: "Auto Closing Brackets",
            category: "Editor",
            help: "Insert a matching closing bracket or wrap selected text when typing an opener.",
            aliases: "pair parentheses braces square brackets",
            control: Control::Bool,
            document: true,
        },
        Setting {
            id: "editor.auto_closing_quotes",
            default: DefaultValue::Bool(true),
            name: "Auto Closing Quotes",
            category: "Editor",
            help: "Insert a matching quote or wrap selected text when typing a quote.",
            aliases: "pair string apostrophe double quote",
            control: Control::Bool,
            document: true,
        },
        Setting {
            id: "editor.bracket_matching",
            default: DefaultValue::Bool(true),
            name: "Bracket Matching",
            category: "Editor",
            help: "Outline matching brackets beside the primary caret without changing text.",
            aliases: "pair highlight parentheses braces",
            control: Control::Bool,
            document: true,
        },
        display_toggle(
            "editor.highlight_current_line",
            "Highlight Current Line",
            "Tint the line with the caret and brighten its line number.",
            "active line caret cursor row",
        ),
        display_toggle(
            "editor.indent_guides",
            "Indent Guides",
            "Draw vertical guides at each indentation step, emphasising the caret's block.",
            "indentation lines vertical rulers",
        ),
        display_toggle(
            "editor.line_blame",
            "Who Changed the Line",
            "After the caret rests on a line, note who last changed it and in which commit.",
            "git blame author annotation inline",
        ),
        Setting {
            id: "editor.auto_indent",
            default: DefaultValue::Bool(true),
            name: "Auto Indent",
            category: "Editor",
            help: "Carry line indentation forward on Enter and indent after an opening bracket.",
            aliases: "newline enter indent",
            control: Control::Bool,
            document: true,
        },
        Setting {
            id: "editor.detect_indentation",
            default: DefaultValue::Bool(true),
            name: "Detect Indentation",
            category: "Editor",
            help: "Infer tabs or spaces and indentation width from the first 200 lines of a file.",
            aliases: "tab spaces indentation detection",
            control: Control::Bool,
            document: true,
        },
        Setting {
            id: "editor.indent_size",
            default: DefaultValue::Number(4.0),
            name: "Indent Size",
            category: "Editor",
            help: "Number of spaces for Tab and new indentation when detection is disabled or inconclusive.",
            aliases: "tab size width spaces",
            control: Control::Number(1.0, 8.0),
            document: true,
        },
        Setting {
            id: "editor.insert_spaces",
            default: DefaultValue::Bool(true),
            name: "Insert Spaces",
            category: "Editor",
            help: "Use spaces instead of tab characters when indentation detection is disabled or inconclusive.",
            aliases: "tabs spaces whitespace",
            control: Control::Bool,
            document: true,
        },
        Setting {
            id: "editor.syntax_highlighting",
            default: DefaultValue::Bool(true),
            name: "Syntax Highlighting",
            category: "Editor",
            help: "Color recognized code tokens without changing document content.",
            aliases: "code color language tokens",
            control: Control::Bool,
            document: true,
        },
        Setting {
            id: "editor.color_scheme",
            default: DefaultValue::Choice("workbench"),
            name: "Code Color Scheme",
            category: "Editor",
            help: "Editor background and code colors. Workbench follows the appearance theme; explicit choices apply only to this editor.",
            aliases: "theme syntax highlight colors dark light contrast",
            control: Control::Choice(&[
                "workbench",
                "lumen-dark",
                "lumen-light",
                "lumen-high-contrast",
            ]),
            document: true,
        },
        Setting {
            id: "editor.semantic_highlighting",
            default: DefaultValue::Bool(true),
            name: "Semantic Highlighting",
            category: "Editor",
            help: "Refine identifier colors with language-server semantic tokens when a server provides them. Parser highlighting is always the baseline.",
            aliases: "lsp tokens rust-analyzer gopls color language server",
            control: Control::Bool,
            document: true,
        },
        Setting {
            id: "editor.font_family",
            default: DefaultValue::Choice("platform"),
            name: "Font Family",
            category: "Editor",
            help: "Platform monospace font, or bundled Hack or JetBrains Mono. Embedded fallbacks remain available.",
            aliases: "typeface text font",
            control: Control::Choice(&["platform", "Hack", "JetBrains Mono"]),
            document: true,
        },
        Setting {
            id: "editor.font_size",
            default: DefaultValue::Number(14.0),
            name: "Font Size",
            category: "Editor",
            help: "Editor text size in logical pixels. Does not change document content.",
            aliases: "text size typography",
            control: Control::Number(8.0, 48.0),
            document: true,
        },
        Setting {
            id: "editor.line_height",
            default: DefaultValue::Number(18.0),
            name: "Line Height",
            category: "Editor",
            help: "Row height in logical pixels; must be at least the font size.",
            aliases: "line spacing typography",
            control: Control::Number(8.0, 80.0),
            document: true,
        },
    ],
};

fn validate(layer: &super::Layer) -> Result<(), String> {
    let number = |id: &str| match &layer[id] {
        super::Value::Number(value) => *value,
        _ => unreachable!("validated schema type"),
    };
    if number("editor.indent_size").fract() != 0.0 {
        Err("Indent size must be a whole number.".into())
    } else if number("editor.line_height") < number("editor.font_size") {
        Err("Line height must be at least the font size (including inherited values).".into())
    } else {
        Ok(())
    }
}
