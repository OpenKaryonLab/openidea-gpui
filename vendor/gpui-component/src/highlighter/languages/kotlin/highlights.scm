;; Kotlin highlights for tree-sitter-kotlin-ng (the grammar that is linked: both Kotlin crates export
;; `tree_sitter_kotlin`). Highlight names are those of this project's registry. The highlighter keeps the
;; FIRST capture of a range: specific patterns come before the `(identifier) @variable` catch-all.

[
	(line_comment)
	(block_comment)
] @comment

(number_literal) @number
(float_literal) @number
((identifier) @boolean
  (#any-of? @boolean "true" "false" "null"))
(character_literal) @string
(string_literal) @string
(multiline_string_literal) @string
(escape_sequence) @string.escape
(interpolation ["$" "${" "}"] @punctuation.special)
;; This grammar can split $name into two adjacent string_content nodes.
;; Only colour a dollar immediately followed by an identifier start.
((string_content) @punctuation.special
 . (string_content) @_after_dollar
 (#eq? @punctuation.special "$")
 (#match? @_after_dollar "^[\\p{L}_]"))

[
	(class_modifier)
	(member_modifier)
	(function_modifier)
	(property_modifier)
	(platform_modifier)
	(variance_modifier)
	(parameter_modifier)
	(visibility_modifier)
	(reification_modifier)
	(inheritance_modifier)
] @keyword

[
	"package"
	"import"
	"typealias"
	"val"
	"var"
	"enum"
	"class"
	"object"
	"interface"
	"companion"
	"constructor"
	"init"
	"where"
	"by"
	"fun"
	"if"
	"else"
	"when"
	"for"
	"do"
	"while"
	"return"
	"throw"
	"try"
	"catch"
	"finally"
	"in"
	"is"
	"as"
] @keyword

(class_declaration name: (identifier) @type)
(object_declaration name: (identifier) @type)
(companion_object name: (identifier) @type)
(type_alias type: (identifier) @type)
(user_type (identifier) @type)
(type_parameter (identifier) @type)

(function_declaration name: (identifier) @function)

(call_expression . (identifier) @function.call)
(call_expression . (navigation_expression (identifier) @function.call .))

(annotation (user_type (identifier) @attribute))
(annotation (constructor_invocation (user_type (identifier) @attribute)))

(enum_entry (identifier) @constant)
(class_parameter ["val" "var"] (identifier) @property ":")
(class_body (property_declaration (variable_declaration (identifier) @property)))
(navigation_expression (identifier) @property .)
(parameter (identifier) @variable)
(class_parameter (identifier) @variable)

[
	(this_expression)
	(super_expression)
] @variable.special

(identifier) @variable
