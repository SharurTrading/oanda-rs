"""Offline tests proving each coverage-gate check can fail.

A gate check that cannot fail for the artifact it claims to verify makes
every "tested" row unfalsifiable. Each test here fabricates the artifact the
check exists to reject and asserts the error fires — and that the legitimate
form still passes with nothing else firing. The real checked-in state is
asserted clean once, which is the property that gives the rest meaning.
"""

import unittest

import check_coverage

SPEC = b'{"paths": {}, "definitions": []}'
UNRELATED = (
    'pinned OpenAPI checksum changed',
    'endpoint drift changed',
    'definition drift changed',
)


def has(errors, fragment):
    return any(fragment in error for error in errors)


def unrelated(errors):
    """Errors every synthetic stub produces regardless of the check under test."""
    return [error for error in errors if not any(mark in error for mark in UNRELATED)]


def operation(**overrides):
    entry = {
        'method': 'GET', 'path': '/v3/widgets', 'public_method': 'list_widgets',
        'kind': 'query', 'rejection': 'generic', 'status': 'tested',
        'test': 'widgets_fixture',
    }
    entry.update(overrides)
    return entry


def definition(**overrides):
    entry = {'name': 'Widget', 'status': 'tested',
             'test': 'widget_contract'}
    entry.update(overrides)
    return entry


def ledger(operations=(), definitions=()):
    return {'operations': list(operations), 'definitions': list(definitions)}


class RealStateIsClean(unittest.TestCase):
    def test_the_checked_in_tree_passes_with_no_errors(self):
        self.assertEqual(check_coverage.check(*check_coverage.real_state()), [])


class OperationNames(unittest.TestCase):
    def setUp(self):
        self.ledger, _, self.source, _ = check_coverage.real_state()

    def errors(self, ledger=None, source=None):
        return check_coverage.check_operation_names(ledger or self.ledger, source or self.source)

    def test_the_checked_in_names_match_the_ledger(self):
        self.assertEqual(self.errors(), [])

    def test_a_new_ledger_operation_must_be_named(self):
        grown = {'operations': [*self.ledger['operations'], operation()]}
        self.assertEqual(self.errors(ledger=grown), ['operation missing from Operation: list_widgets'])

    def test_a_name_outside_the_ledger_fails(self):
        shrunk = {'operations': [op for op in self.ledger['operations']
                                 if op['public_method'] != 'close_trade']}
        self.assertEqual(self.errors(ledger=shrunk),
                         ['Operation names no ledger operation: close_trade'])

    def test_a_method_sending_under_another_operation_fails(self):
        source = self.source.replace('Operation::CloseTrade,', 'Operation::CancelOrder,')
        self.assertEqual(self.errors(source=source), [
            "method sends its request under another operation: close_trade: ['CancelOrder']"])

    def test_an_extra_row_fails_however_it_is_written(self):
        for row in ('Extra => "extra_call",', 'Extra => "extra_call", // later',
                    'Extra=>"extra_call",'):
            with self.subTest(row=row):
                source = self.source.replace('operations! {\n', f'operations! {{\n    {row}\n')
                self.assertIn('Operation names no ledger operation: extra_call',
                              self.errors(source=source))

    def test_a_commented_out_row_does_not_count(self):
        source = self.source.replace('    CloseTrade => ', '    // CloseTrade => ')
        self.assertEqual(self.errors(source=source),
                         ['operation missing from Operation: close_trade'])

    def test_a_missing_enum_fails(self):
        source = self.source.replace('operations! {', 'other! {')
        self.assertEqual(len(self.errors(source=source)), len(self.ledger['operations']) + 1)


class DecimalFields(unittest.TestCase):
    """A decimal field that could use another crate's choice of format fails the gate."""

    def errors(self, fields, before='#[derive(Serialize, Deserialize)]\n', extra=''):
        return check_coverage.check_decimal_fields(
            f'{before}pub struct Widget {{\n{fields}\n}}\n{extra}')

    def field(self, module, kind, attribute='with'):
        attribute = f'default, {attribute}' if module == 'optional' else attribute
        return f'    #[serde({attribute} = "crate::decimal_wire::{module}")]\n    pub size: {kind},'

    def test_every_checked_in_field_uses_the_exact_format(self):
        source = check_coverage.real_state()[2]
        self.assertEqual(check_coverage.check_decimal_fields(source), [])

    def test_each_checked_in_field_is_seen(self):
        source = check_coverage.real_state()[2]
        for module in ('required', 'optional'):
            with self.subTest(module=module):
                attribute = f'with = "crate::decimal_wire::{module}"'
                stripped = source.replace(attribute, 'default')
                self.assertEqual(len(check_coverage.check_decimal_fields(stripped)),
                                 source.count(attribute))

    def test_the_two_covered_forms_pass(self):
        for fields in (self.field('required', 'Decimal'),
                       self.field('required', 'rust_decimal::Decimal'),
                       self.field('optional', 'Option<Decimal>'),
                       self.field('optional', 'std::option::Option<::rust_decimal::Decimal>'),
                       self.field('required', 'Decimal').replace('(', '(rename = "a]b", ')):
            with self.subTest(fields=fields):
                self.assertEqual(self.errors(fields), [])

    def test_a_field_without_the_whole_format_fails(self):
        missing = 'decimal field without its exact wire format: Widget.size: decimal_wire::'
        for module, fields in (
                ('required', '    pub size: Decimal,'),
                ('optional', '    pub size: Option<Decimal>'),
                ('optional', '    #[serde(rename = "SIZE", default)]\n    pub size: Option<Decimal>,'),
                ('required', self.field('required', 'Decimal', 'deserialize_with')),
                ('required', self.field('required', 'Decimal', 'serialize_with')),
                ('optional', self.field('required', 'Option<Decimal>')),
                ('required', '    // ' + self.field('required', 'Decimal').strip())):
            with self.subTest(fields=fields):
                self.assertEqual(self.errors(fields), [missing + module])

    def test_an_optional_field_that_is_read_needs_a_bare_default(self):
        whole = self.field('optional', 'Option<Decimal>')
        for other in ('', 'default = "size", ', 'rename = "default", '):
            with self.subTest(other=other):
                fields = whole.replace('default, ', other)
                self.assertEqual(self.errors(fields),
                                 ['optional decimal field without default: Widget.size'])
                self.assertEqual(self.errors(fields, before='#[derive(Serialize)]\n'), [])

    def test_no_attribute_text_hides_a_derive(self):
        for reason in ('provider names; kept as sent', 'one } two', 'a \\" quote; b', '// a; b'):
            with self.subTest(reason=reason):
                before = ('#[derive(Serialize, Deserialize)]\n'
                          f'#[allow(non_snake_case, reason = "{reason}")]\n')
                self.assertEqual(
                    self.errors('    pub size: Decimal,', before=before),
                    ['decimal field without its exact wire format: Widget.size: decimal_wire::required'])

    def test_a_form_the_format_does_not_cover_fails(self):
        for kind in ('Vec<Decimal>', 'Option<Vec<Decimal>>', 'crate::Patch<Decimal>',
                     'BTreeMap<String, Decimal>', '(Decimal, Decimal)'):
            with self.subTest(kind=kind):
                self.assertEqual(self.errors(self.field('required', kind))[0][:44],
                                 'decimal held in an unsupported form: Widget:')

    def test_an_alias_or_rename_does_not_hide_a_decimal(self):
        for extra in ('pub type Size = Decimal;', 'use rust_decimal::Decimal as Size;',
                      'type Inner = rust_decimal::Decimal;\ntype Size = Inner;',
                      'type Size = Vec<Decimal>;'):
            with self.subTest(extra=extra):
                self.assertEqual(len(self.errors('    pub size: Size,', extra=extra)), 1)

    def test_tuple_structs_and_enum_payloads_fail(self):
        derive = '#[derive(serde::Serialize)]\n'
        for item in ('pub struct Widget(pub Decimal);', 'enum Widget { All, Units(Decimal) }',
                     'enum Widget { Units { size: Decimal } }'):
            with self.subTest(item=item):
                self.assertEqual(len(check_coverage.check_decimal_fields(derive + item)), 1)

    def test_a_hand_written_implementation_must_be_listed(self):
        source = 'enum {0} {{ Units(Decimal) }}\nimpl Serialize for {0} {{}}\n'
        self.assertEqual(len(check_coverage.check_decimal_fields(source.format('Widget'))), 1)
        self.assertEqual(
            check_coverage.check_decimal_fields(source.format('TradeCloseoutUnits')), [])

    def test_a_type_that_never_reaches_the_wire_is_free(self):
        self.assertEqual(self.errors('    size: Decimal,', before='#[derive(Debug)]\n'), [])


class DefinitionImplementation(unittest.TestCase):
    def test_string_alias_in_any_spelling_is_not_an_implemented_definition(self):
        for target in ('String', 'std::string::String', "&'static str",
                       'serde_json::Value', '()', 'u8', 'bool', 'Vec<String>'):
            with self.subTest(target=target):
                errors = check_coverage.check(
                    ledger(definitions=[definition()]), SPEC,
                    f'pub type Widget = {target};\n', '')
                self.assertTrue(has(errors, 'missing public definition: Widget'))

    def test_laundered_reexport_is_not_an_implemented_definition(self):
        source = 'pub type WidgetAlias = String;\npub use crate::WidgetAlias as Widget;\n'
        errors = check_coverage.check(ledger(definitions=[definition()]), SPEC, source, '')
        self.assertTrue(has(errors, 'missing public definition: Widget'))

    def test_fieldless_struct_is_not_an_implemented_definition(self):
        for declaration in ('pub struct Widget;', 'pub struct Widget {}'):
            with self.subTest(declaration=declaration):
                errors = check_coverage.check(
                    ledger(definitions=[definition()]), SPEC, declaration + '\n', '')
                self.assertTrue(has(errors, 'missing public definition: Widget'))

    def test_typed_alias_and_validated_reexport_pass_with_nothing_else_firing(self):
        source = ('pub type Widget = rust_decimal::Decimal;\n'
                  'pub struct Gadget { pub value: i64 }\n'
                  'pub use crate::Gadget as Doodad;\n')
        tests = ('#[test]\nfn widget_contract() {\n'
                 '    decode_fixture::<oanda_client::models::Widget>(json!("1.5"));\n'
                 '    decode_fixture::<oanda_client::models::Doodad>(json!({"value": 1}));\n'
                 '}\n')
        errors = check_coverage.check(
            ledger(definitions=[definition(),
                                definition(name='Doodad', test='widget_contract')]),
            SPEC, source, tests)
        self.assertEqual(unrelated(errors), [])

    def test_struct_enum_and_tuple_struct_carrying_types_pass(self):
        source = ('pub struct Widget { pub value: i64 }\n'
                  'pub enum Choice { A, Unknown(String) }\n'
                  'pub struct Stamp(DateTime<Utc>);\n')
        errors = check_coverage.check(
            ledger(definitions=[definition(),
                                definition(name='Choice', test='widget_contract'),
                                definition(name='Stamp', test='widget_contract')]),
            SPEC, source, '')
        self.assertEqual([e for e in unrelated(errors) if 'missing public definition' in e], [])


class DefinitionTested(unittest.TestCase):
    def test_a_mention_outside_the_marker_function_counts_for_nothing(self):
        tests = '''
#[test]
fn widget_contract() {
    // the Widget contract is checked elsewhere
}

#[test]
fn unrelated() {
    decode_fixture::<oanda_client::models::Widget>(json!({}));
}
'''
        errors = check_coverage.check(ledger(definitions=[definition()]), SPEC, '', tests)
        self.assertTrue(has(errors, 'test does not decode the definition: Widget'))

    def test_compile_time_bound_is_not_a_decode(self):
        tests = '''
#[test]
fn widget_contract() {
    typed_contract::<oanda_client::models::Widget>();
}
'''
        errors = check_coverage.check(ledger(definitions=[definition()]), SPEC, '', tests)
        self.assertTrue(has(errors, 'test does not decode the definition: Widget'))

    def test_decode_inside_the_marker_function_passes_cleanly(self):
        source = 'pub struct Widget { pub value: i64 }\n'
        tests = '''
#[test]
fn widget_contract() {
    decode_fixture::<oanda_client::models::Widget>(json!({"value": 1}));
}
'''
        errors = check_coverage.check(ledger(definitions=[definition()]), SPEC, source, tests)
        self.assertEqual(unrelated(errors), [])

    def test_marker_pointing_at_a_plain_helper_fails(self):
        source = 'pub struct Widget { pub value: i64 }\n'
        tests = '''
fn widget_contract() {
    decode_fixture::<oanda_client::models::Widget>(json!({"value": 1}));
}
'''
        errors = check_coverage.check(ledger(definitions=[definition()]), SPEC, source, tests)
        self.assertTrue(has(errors, 'missing definition test marker: Widget'))

    def test_marker_that_is_not_a_function_fails(self):
        tests = 'const widget_contract: &str = "widget_contract Widget";\n'
        errors = check_coverage.check(ledger(definitions=[definition()]), SPEC, '', tests)
        self.assertTrue(has(errors, 'missing definition test marker: Widget'))


class OperationTested(unittest.TestCase):
    SOURCE = '''
pub struct ListWidgetsResponse { pub value: i64 }
pub async fn list_widgets(&self)
    -> std::result::Result<crate::ApiResponse<ListWidgetsResponse>,
                           crate::OperationError<crate::GenericRejection>> { Ok(()) }
'''
    TESTS = '''
#[test]
fn widgets_fixture() {
    let _ = client.list_widgets();
}
'''

    def test_call_outside_the_marker_function_fails(self):
        tests = '''
#[test]
fn widgets_fixture() {
    assert!(true);
}

#[test]
fn other() {
    let _ = client.list_widgets();
}
'''
        errors = check_coverage.check(
            ledger(operations=[operation()]), SPEC, self.SOURCE, tests)
        self.assertTrue(has(errors, 'test does not call public method'))

    def test_missing_marker_function_fails(self):
        errors = check_coverage.check(
            ledger(operations=[operation(test='ghost')]), SPEC, self.SOURCE, self.TESTS)
        self.assertTrue(has(errors, 'missing test marker'))

    def test_generic_rejection_must_appear_in_the_method_signature(self):
        source = self.SOURCE.replace('crate::OperationError<crate::GenericRejection>',
                                     'crate::OperationError<OtherRejection>')
        errors = check_coverage.check(
            ledger(operations=[operation()]), SPEC, source, self.TESTS)
        self.assertTrue(has(errors, 'generic rejection not typed in method'))

    def test_response_named_only_elsewhere_fails(self):
        # The operation's own struct exists, but its method returns another
        # operation's response type: presence anywhere must not satisfy it.
        source = self.SOURCE.replace('ApiResponse<ListWidgetsResponse>',
                                     'ApiResponse<ListGadgetsResponse>')
        source += 'pub struct ListGadgetsResponse { pub value: i64 }\n'
        errors = check_coverage.check(
            ledger(operations=[operation()]), SPEC, source, self.TESTS)
        self.assertTrue(has(errors, 'missing typed response'))

    def test_endpoint_rejection_anchored_to_the_method_signature(self):
        source = '''
pub struct ListWidgetsResponse { pub value: i64 }
pub struct ListWidgetsRejection { pub value: i64 }
pub struct ListGadgetsRejection { pub value: i64 }
pub async fn list_widgets(&self)
    -> std::result::Result<crate::ApiResponse<ListWidgetsResponse>,
                           crate::OperationError<ListWidgetsRejection>> { Ok(()) }
'''
        errors = check_coverage.check(
            ledger(operations=[operation(rejection='endpoint')]), SPEC, source, self.TESTS)
        self.assertEqual(unrelated(errors), [])
        wrong = source.replace('OperationError<ListWidgetsRejection>',
                               'OperationError<ListGadgetsRejection>')
        errors = check_coverage.check(
            ledger(operations=[operation(rejection='endpoint')]), SPEC, wrong, self.TESTS)
        self.assertTrue(has(errors, 'missing typed rejection'))


class OperationClassification(unittest.TestCase):
    def test_invalid_kind_fails(self):
        errors = check_coverage.check(ledger(operations=[operation(kind='banana')]), SPEC, '', '')
        self.assertTrue(has(errors, 'invalid kind'))
        self.assertTrue(has(errors, "'banana'"))

    def test_kind_disagreeing_with_the_path_fails(self):
        errors = check_coverage.check(
            ledger(operations=[operation(path='/v3/widgets/stream', kind='query',
                                         rejection='generic')]), SPEC, '', '')
        self.assertTrue(has(errors, 'disagrees with path'))

    def test_invalid_rejection_value_fails(self):
        errors = check_coverage.check(
            ledger(operations=[operation(rejection='invented')]), SPEC, '', '')
        self.assertTrue(has(errors, 'records no rejection decision'))


class StreamContract(unittest.TestCase):
    def test_any_stream_path_needs_a_typed_stream_event(self):
        # Not one of the two historically hardcoded method names: the check
        # itself must be general.
        plain = '''
pub async fn stream_widget_events(&self) -> Result<()> { Ok(()) }
'''
        errors = check_coverage.check(
            ledger(operations=[operation(
                path='/v3/widgets/stream', public_method='stream_widget_events',
                kind='stream', rejection='stream')]),
            SPEC, plain, '')
        self.assertTrue(has(errors, 'missing typed stream contract'))

    def test_untyped_stream_element_fails(self):
        for element in ('String', 'serde_json::Value', 'Box<dyn std::error::Error>'):
            with self.subTest(element=element):
                source = (f'pub async fn stream_widget_events(&self) '
                          f'-> Result<HttpStream<{element}>> {{ todo!() }}\n')
                errors = check_coverage.check(
                    ledger(operations=[operation(
                        path='/v3/widgets/stream', public_method='stream_widget_events',
                        kind='stream', rejection='stream')]),
                    SPEC, source, '')
                self.assertTrue(has(errors, 'missing typed stream contract'))

    def test_a_comment_cannot_satisfy_the_stream_contract(self):
        source = ('pub async fn stream_widget_events(&self) '
                  '-> Result<()> /* HttpStream<WidgetStreamEvent> */ { todo!() }\n')
        errors = check_coverage.check(
            ledger(operations=[operation(
                path='/v3/widgets/stream', public_method='stream_widget_events',
                kind='stream', rejection='stream')]),
            SPEC, source, '')
        self.assertTrue(has(errors, 'missing typed stream contract'))

    def test_typed_stream_event_enum_passes_cleanly(self):
        source = ('pub enum WidgetStreamEvent { Beat }\n'
                  'pub async fn stream_widget_events(&self) '
                  '-> Result<HttpStream<WidgetStreamEvent>> { todo!() }\n')
        tests = ('#[test]\nfn widgets_fixture() {\n'
                 '    let _ = client.stream_widget_events();\n'
                 '}\n')
        errors = check_coverage.check(
            ledger(operations=[operation(
                path='/v3/widgets/stream', public_method='stream_widget_events',
                kind='stream', rejection='stream')]),
            SPEC, source, tests)
        self.assertEqual(unrelated(errors), [])


if __name__ == '__main__':
    unittest.main()
