; SQL in the strings of MyBatis's @Select, @Insert, @Update and @Delete: one literal, several joined with `+`, or an
; array of parts. A `<script>` statement is dynamic SQL in XML and stays a string.

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_array_initializer (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (element_value_array_initializer (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_array_initializer (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (element_value_array_initializer (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_array_initializer (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (element_value_array_initializer (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_array_initializer (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (element_value_array_initializer (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (binary_expression left: (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression left: (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_array_initializer (binary_expression left: (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (element_value_array_initializer (binary_expression left: (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))))))
  (#match? @_name "^(org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))
