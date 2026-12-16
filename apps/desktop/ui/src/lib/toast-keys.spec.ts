import { describe, expect, it } from 'vitest';
import english from '../../messages/en.json';
import dutch from '../../messages/nl.json';

const rustSources = import.meta.glob(
	['../../../../../crates/*/src/**/*.rs', '../../../src-tauri/src/**/*.rs'],
	{ query: '?raw', import: 'default', eager: true }
) as Record<string, string>;

const literal = String.raw`"([a-z][a-z0-9_]*)"`;

/** The arguments of each call to `callee`, split at the commas that are not inside parentheses. */
function callsTo(source: string, callee: string): string[][] {
	const calls: string[][] = [];
	for (
		let at = source.indexOf(`${callee}(`);
		at !== -1;
		at = source.indexOf(`${callee}(`, at + 1)
	) {
		const args: string[] = [];
		let depth = 0;
		let argStart = at + callee.length + 1;
		for (let i = argStart; i < source.length; i++) {
			if (source[i] === '(') depth++;
			else if (source[i] === ',' && depth === 0) {
				args.push(source.slice(argStart, i));
				argStart = i + 1;
			} else if (source[i] === ')') {
				if (depth === 0) {
					args.push(source.slice(argStart, i));
					break;
				}
				depth--;
			}
		}
		calls.push(args);
	}
	return calls;
}

/** The source without its `#[cfg(test)]` modules. rustfmt closes a module at the indentation of its attribute. */
function withoutTestModules(source: string): string {
	return source.replace(
		/^([ \t]*)#\[cfg\(test\)\]\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*(?:;|\{[\s\S]*?^\1\})/gm,
		''
	);
}

/** The message keys that production code in a Rust file raises as a toast or as its action label. */
function toastKeysIn(source: string): string[] {
	const production = withoutTestModules(source);
	const keys = [
		...production.matchAll(
			new RegExp(String.raw`Toast::(?:success|info|warning|error)\(\s*${literal}`, 'g')
		),
		...production.matchAll(new RegExp(String.raw`Toast::new\(\s*[\w:]+,\s*${literal}`, 'g')),
		...production.matchAll(new RegExp(String.raw`message_key:\s*${literal}`, 'g'))
	].map((found) => found[1]);
	for (const [, actionKey] of callsTo(production, 'raise_with_action')) {
		keys.push(...(actionKey?.trim().match(new RegExp(`^${literal}$`)) ?? []).slice(1));
	}
	for (const keyMatch of production.matchAll(
		/let message_key = match [^{]*\{([\s\S]*?)\n\s*\};/g
	)) {
		for (const arm of keyMatch[1].matchAll(
			new RegExp(String.raw`=>\s*(?:\{\s*)?${literal}`, 'g')
		)) {
			keys.push(arm[1]);
		}
	}
	return keys;
}

describe('the message keys Rust raises as toasts', () => {
	it('are found as a literal key, an action label, a key field and the arms of every key match', () => {
		const source = `
			toasts.raise(Toast::error("stream_lost").param("server", "main"));
			toasts.raise_with_action(Toast::warning("update_ready").countdown(Duration::from_secs(8)), "restart");
			let toast = Toast::new(ToastKind::Info, "now_playing");
			Failure { message_key: "audio_backend_unknown", cause };
			let message_key = match self {
				Io(NotFound) => "file_missing",
				Io(Other | Closed) => {
					"file_unreadable"
				}
				Empty => "file_empty",
			};
			let message_key = match &err {
				Device(NoDefault) => "output_no_device",
				_ => "output_failed",
			};
		`;

		expect(toastKeysIn(source).sort()).toEqual([
			'audio_backend_unknown',
			'file_empty',
			'file_missing',
			'file_unreadable',
			'now_playing',
			'output_failed',
			'output_no_device',
			'restart',
			'stream_lost',
			'update_ready'
		]);
	});

	it('skip test modules and keep the code around them', () => {
		const source = `
			#[cfg(test)]
			mod security_tests;
			#[cfg(test)]
			pub(crate) mod captured {
				fn raise() { Toast::error("only_in_captured"); }
			}
			#[cfg(test)]
			const TEST_ORIGIN: &str = "origin";
			fn before() { Toast::error("before_tests"); }
			#[cfg(test)]
			mod tests {
				fn raise() { Toast::error("only_in_tests"); }
				mod nested {
					fn raise() { Toast::error("only_in_nested_tests"); }
				}
			}
			fn after() { Toast::error("after_tests"); }
		`;

		expect(toastKeysIn(source).sort()).toEqual(['after_tests', 'before_tests']);
	});

	const raised = [...new Set(Object.values(rustSources).flatMap(toastKeysIn))].sort();

	it('include the keys the code raises today', () => {
		expect(raised).toContain('deck_load_failed_missing');
		expect(raised).toContain('audio_output_not_found');
	});

	it.each(raised)('%s has a message in English and in Dutch', (messageKey) => {
		expect(english).toHaveProperty(messageKey);
		expect(dutch).toHaveProperty(messageKey);
	});
});
