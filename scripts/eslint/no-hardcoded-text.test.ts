import { describe, it } from 'node:test';
import { RuleTester } from 'eslint';
import svelteParser from 'svelte-eslint-parser';
import { noHardcodedText } from './no-hardcoded-text.ts';

RuleTester.describe = describe;
RuleTester.it = it;

const ruleTester = new RuleTester({
	languageOptions: { parser: svelteParser, parserOptions: { parser: 'espree' } }
});

ruleTester.run('no-hardcoded-text', noHardcodedText, {
	valid: [
		'<p>{m.greeting()}</p>',
		'<p>{count}</p>',
		'<p>&bull; 12 / 34 %</p>',
		'<span class="font-bold">{label}</span>',
		'<input aria-label={m.close()} placeholder={placeholder} />',
		'<Modal title={title} />',
		'<p>{active ? m.on_air() : m.off_air()}</p>',
		'<span class={active ? "text-danger-400" : "text-primary-500"}>{m.x()}</span>',
		'<span translate="no">Streamline</span>',
		'<p translate="no">Streamline <b>FM</b></p>',
		'<input translate="no" placeholder="Streamline" />',
		'<style>.a::after { content: "Hello"; }</style>',
		'<script>let { placeholder = m.recording() } = $props();</script>',
		'<script>let { size = "large" } = $props();</script>'
	],
	invalid: [
		{
			code: '<p>Hello world</p>',
			errors: [{ messageId: 'text', data: { text: 'Hello world' } }]
		},
		{
			code: '<p>\n\tSave <b>now</b>\n</p>',
			errors: [
				{ messageId: 'text', data: { text: 'Save' } },
				{ messageId: 'text', data: { text: 'now' } }
			]
		},
		{
			code: '<button aria-label="Close" title="Close"></button>',
			errors: [
				{ messageId: 'attribute', data: { name: 'aria-label', text: 'Close' } },
				{ messageId: 'attribute', data: { name: 'title', text: 'Close' } }
			]
		},
		{
			code: '<TextField label="Name" placeholder={"Type here"} />',
			errors: [
				{ messageId: 'attribute', data: { name: 'label', text: 'Name' } },
				{ messageId: 'attribute', data: { name: 'placeholder', text: 'Type here' } }
			]
		},
		{
			code: "<span>{active ? 'ON AIR' : 'OFF AIR'}</span>",
			errors: [
				{ messageId: 'text', data: { text: 'ON AIR' } },
				{ messageId: 'text', data: { text: 'OFF AIR' } }
			]
		},
		{
			code: '<span>{`${count} items`}</span>',
			errors: [{ messageId: 'text', data: { text: 'items' } }]
		},
		{
			code: "<span>{name || 'Unknown'}</span>",
			errors: [{ messageId: 'text', data: { text: 'Unknown' } }]
		},
		{
			code: '<div translate="no"><p>Streamline</p></div><p>Streamline</p>',
			errors: [{ messageId: 'text', data: { text: 'Streamline' } }]
		},
		{
			code: "<script>let { placeholder = '(none selected)' } = $props();</script>",
			errors: [{ messageId: 'prop', data: { name: 'placeholder', text: '(none selected)' } }]
		}
	]
});
