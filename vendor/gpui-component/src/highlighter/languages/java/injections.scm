; SQL in the strings of MyBatis's @Select, @Insert, @Update and @Delete and of Spring Data's @NativeQuery: one literal, several joined with `+`, or an
; array of parts. A `<script>` statement is dynamic SQL in XML and stays a string.

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_array_initializer (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (element_value_array_initializer (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_array_initializer (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (element_value_array_initializer (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_array_initializer (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (element_value_array_initializer (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_array_initializer (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (element_value_array_initializer (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (binary_expression left: (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression left: (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_array_initializer (binary_expression left: (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (element_value_array_initializer (binary_expression left: (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))))))
  (#match? @_name "^((org[.]apache[.]ibatis[.]annotations[.])?(Select|Insert|Update|Delete)|(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery)$")
  (#eq? @_key "value")
  (#not-match? @injection.content "^\\s*</?script")
  (#set! injection.language "sql"))

; The queries JPA and Hibernate name, JPQL ones included (SQL's keywords are JPQL's too), and @NativeQuery's countQuery.

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))
  (#match? @_name "^((jakarta|javax)[.]persistence[.]|org[.]hibernate[.]annotations[.])?Named(Native)?Query$")
  (#eq? @_key "query")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))
  (#match? @_name "^((jakarta|javax)[.]persistence[.]|org[.]hibernate[.]annotations[.])?Named(Native)?Query$")
  (#eq? @_key "query")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))
  (#match? @_name "^((jakarta|javax)[.]persistence[.]|org[.]hibernate[.]annotations[.])?Named(Native)?Query$")
  (#eq? @_key "query")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))))
  (#match? @_name "^((jakarta|javax)[.]persistence[.]|org[.]hibernate[.]annotations[.])?Named(Native)?Query$")
  (#eq? @_key "query")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression left: (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))))
  (#match? @_name "^((jakarta|javax)[.]persistence[.]|org[.]hibernate[.]annotations[.])?Named(Native)?Query$")
  (#eq? @_key "query")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))
  (#match? @_name "^(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery$")
  (#eq? @_key "countQuery")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))
  (#match? @_name "^(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery$")
  (#eq? @_key "countQuery")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))
  (#match? @_name "^(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery$")
  (#eq? @_key "countQuery")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content)))))))
  (#match? @_name "^(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery$")
  (#eq? @_key "countQuery")
  (#set! injection.language "sql"))

((annotation
  name: [(identifier) (scoped_identifier)] @_name
  arguments: (annotation_argument_list
    (element_value_pair key: (identifier) @_key value: (binary_expression left: (binary_expression left: (binary_expression left: (binary_expression (string_literal [(string_fragment) (multiline_string_fragment)] @injection.content))))))))
  (#match? @_name "^(org[.]springframework[.]data[.]jpa[.]repository[.])?NativeQuery$")
  (#eq? @_key "countQuery")
  (#set! injection.language "sql"))
