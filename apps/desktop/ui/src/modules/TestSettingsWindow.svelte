<script module lang="ts">
	import { m } from '../paraglide/messages.js';
	import type { WindowSetting } from '../windows/window-settings';

	/**
	 * Only debug builds know it: a module with a setting of every kind, to try the settings dialog
	 * with until plugins show their own there (#639). It is in no package, so a layout gets a window
	 * of it by hand.
	 */
	export const TEST_SETTINGS_MODULE_ID = 'com.example.settings';

	export function testSettings(): WindowSetting[] {
		return [
			{ key: 'switch', label: m.test_settings_switch(), value: false },
			{
				kind: 'number',
				key: 'number',
				label: m.test_settings_number(),
				value: 10,
				minimum: 0,
				maximum: 60,
				step: 0.5,
				unit: m.test_settings_unit()
			},
			{
				kind: 'choice',
				key: 'choice',
				label: m.test_settings_choice(),
				value: 'first',
				choices: [
					{ value: 'first', label: m.test_settings_choice_first() },
					{ value: 'second', label: m.test_settings_choice_second() }
				]
			},
			{
				kind: 'text',
				key: 'text',
				label: m.test_settings_text(),
				value: m.test_settings_text_default(),
				maxLength: 20
			}
		];
	}
</script>

<script lang="ts">
	import type { WindowSaves } from '../windows/window-settings';

	let { saves }: { saves: WindowSaves } = $props();
</script>

<ul class="flex h-full flex-col gap-1 overflow-auto p-3 text-sm select-text">
	{#each testSettings() as setting (setting.key)}
		<li class="wrap-anywhere">{setting.label}: {saves.settingValue(setting.key)}</li>
	{/each}
</ul>
