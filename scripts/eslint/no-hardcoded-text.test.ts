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
		'<script>let { size = "large" } = $props();</script>',
		'<script>let { title, ...rest } = $props();</script>',
		'<p>{count + 1}</p>',
		'<p>{first + second}</p>',
		'<span class={"w-" + size}>{m.x()}</span>',
		'<input aria-label={m.close() + suffix} />',
		'<input style:padding-right={"calc(2ch + 1rem)"} />',
		'<script>const classes = $derived(active ? "text-danger-400" : "text-primary-500");</script><span class={classes}>{m.x()}</span>',
		'<script>const inputId = $derived(`field-${name}`);</script><input id={inputId} />',
		'<script>const href = $derived("https://example.com/" + path);</script><a href={href}>{m.x()}</a>',
		'<script>const eventName = $derived(active ? "pointerdown" : "click"); window.addEventListener(eventName, handle);</script><p>{m.x()}</p>',
		'<script>const rowKey = $derived("row-" + id);</script>{#each rows as row (rowKey)}<p>{m.x()}</p>{/each}',
		'<script>import { m } from "./messages.js"; const text = $derived(m.status({ count }));</script><p>{text}</p>',
		'<script>const percent = $derived(`${value}%`);</script><p>{percent}</p>',
		'<script>const versionLabel = $derived(`v${version}`);</script><p>{versionLabel}</p>',
		'<script>const name = $derived("Streamline");</script><span translate="no">{name}</span>'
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
		},
		{
			code: "<p>{'Hello ' + name}</p>",
			errors: [{ messageId: 'text', data: { text: 'Hello' } }]
		},
		{
			code: "<p>{count + ' items'}</p>",
			errors: [{ messageId: 'text', data: { text: 'items' } }]
		},
		{
			code: "<p>{'Hello' + ' ' + name}</p>",
			errors: [{ messageId: 'text', data: { text: 'Hello' } }]
		},
		{
			code: "<button aria-label={'Close ' + name}></button>",
			errors: [{ messageId: 'attribute', data: { name: 'aria-label', text: 'Close' } }]
		},
		{
			code: '<script>const encoderCountText = $derived(`${count} encoder${count !== 1 ? "s" : ""} active`);</script><span>{encoderCountText}</span>',
			errors: [
				{ messageId: 'derived', data: { name: 'encoderCountText', text: 'encoder' } },
				{ messageId: 'derived', data: { name: 'encoderCountText', text: 'active' } }
			]
		},
		{
			code: '<script>const cpuText = $derived(cpu === undefined ? null : `CPU: ${cpu}%`);</script>{#if cpuText}<span>{cpuText}</span>{/if}',
			errors: [{ messageId: 'derived', data: { name: 'cpuText', text: 'CPU:' } }]
		},
		{
			code: "<script>const status = $derived(live ? 'On air' : 'Off air');</script><p>{status}</p>",
			errors: [
				{ messageId: 'derived', data: { name: 'status', text: 'On air' } },
				{ messageId: 'derived', data: { name: 'status', text: 'Off air' } }
			]
		},
		{
			code: "<script>const heading = $derived('Hello ' + name);</script><Modal title={heading} />",
			errors: [{ messageId: 'derived', data: { name: 'heading', text: 'Hello' } }]
		},
		{
			code: '<script>const greeting = $derived("Welcome back");</script><span translate="no">{greeting}</span><p>{greeting}</p>',
			errors: [{ messageId: 'derived', data: { name: 'greeting', text: 'Welcome back' } }]
		}
	]
});
