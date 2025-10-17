/**
 * @file Loxish grammar for tree-sitter
 * @author abnormalmaps <abnormalmaps@gmail.com>
 * @license MIT
 */

/// <reference types="tree-sitter-cli/dsl" />
// @ts-check

module.exports = grammar({
  name: "loxish",

  extras: $ => [
    /\s|\\\r?\n/,
    /\/\/.*?\r?\n/,
  ],

  /*
  reserved: {
    global: $ => [
      "true",
      "false",
      "this",
      "nil",
      "super",
    ],
  },
  */

  rules: {
    // TODO: add the actual grammar rules
    source_file: $ => repeat($._declaration),


    _declaration: $ => choice(
      $.class_declaration,
      $.function_declaration,
      $.variable_declaration,
      $._statement,
    ),

    class_declaration: $ => seq(
      'class', field('name', $.identifier), optional(seq('<', field('super', $.identifier))),
      '{', repeat($.function), '}'
    ),

    function_declaration: $ => seq('fun', $.function),

    variable_declaration: $ => seq('var', $.identifier, optional(seq('=', $._expression)), ';'),

    function: $ => seq(
      field('name', $.identifier), '(', optional($._parameters), ')', field('body', $.block)
    ),

    _parameters: $ => seq($.identifier, optional(seq(',', $.identifier))),

    _statement: $ => choice(
      $.expression_statement,
      $.for_statement,
      $.if_statement,
      $.print_statement,
      $.return_statement,
      $.while_statement,
      $.block
    ),

    for_statement: $ => seq(
      'for', '(', 
      field('initializer', choice($.variable_declaration, $.expression_statement, ';')),
      field('condition', seq(optional($._expression), ';')),
      field('increment', optional($._expression)),
      ')',
      $._statement,
    ),

    if_statement: $ => seq(
      'if', '(', $._expression, ')', $._statement,
    ),

    print_statement: $ => seq(
      'print', $._expression, ';',
    ),

    return_statement: $ => seq(
      'return', $._expression, ';',
    ),

    while_statement: $ => seq(
      'while', '(', $._expression, ')', $._statement,
    ),

    block: $ => seq(
      '{', repeat($._declaration), '}'
    ),

    expression_statement: $ => seq(
      $._expression, ';'
    ),

    _expression: $ => choice(
      $.assignment_expression,
      $.binary_expression,
      $.unary_expression,
      $.call_expression,
      $.field_get,
      // Array extentsion
      $.array_index,
      $.array_literal,
      $._primary
    ),

    assignment_expression: $ => prec(
      -1,
      seq(
      field('left', $._assignment_lhs), '=', $._expression
    )),

    _assignment_lhs: $ => prec (
      7,
      choice(
        seq($._expression, '.', $.identifier),
        seq($._expression, '[', $._expression, ']'),
        $.identifier,
    )),

    binary_expression: $ => choice(
      prec.left(0, seq(field('left', $._expression), field('operator', "or"), field('right', $._expression))),
      prec.left(1, seq(field('left', $._expression), field('operator', "and"), field('right', $._expression))),
      prec.left(2, seq(field('left', $._expression), field('operator', choice("!=", "==")), field('right', $._expression))),
      prec.left(3, seq(field('left', $._expression), field('operator', choice(">", ">=", "<", "<=")), field('right', $._expression))),
      prec.left(4, seq(field('left', $._expression), field('operator', choice("+", "-")), field('right', $._expression))),
      prec.left(5, seq(field('left', $._expression), field('operator', choice("*", "/")), field('right', $._expression))),
    ),

    unary_expression: $ => prec.right(
      6,
      seq(field('operator', choice("-", "!")), $._expression),
    ),

    call_expression: $ => prec(
      7,
        seq(field('function', $._expression), '(', optional($._arguments), ')'),
    ),

    field_get: $ => prec(
      7,
      seq($._expression, token("."), field('field', $.identifier)),
    ),

    // Array extentsion
    array_index: $ => prec(
      7,
      seq($._expression, '[', field('index', $._expression), ']'),
    ),

    array_literal: $ => seq('[', optional($._arguments), ']'),

    _arguments: $ => seq($._expression, repeat(seq(token(","), $._expression))),

    _primary: $ => prec(
      8,
      choice(
        $.literal,
        $.string,
        $.number,
        $.parenthesis,
        $.array_literal,
        $.identifier,
    )),

    string : $ => /".*?"/,

    number : $ => /-?[0-9]+(.[0-9]+)?/,

    word: $ => $.identifier,

    identifier: $ => /(\p{XID_START})(\p{XID_Continue})*/,

    // TODO: We should try to reject these as identifiers? not sure how to do that other than
    // reserved, which is supposedly half-baked
    literal: $ => choice("true", "false", "nil", "this"),

    parenthesis: $ => seq('(', $._expression, ')'),

    super: $ => seq('super', '.', $.identifier),
  }
});
