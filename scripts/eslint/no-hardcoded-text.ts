import type { Rule } from 'eslint';

interface SvelteNode {
	type: string;
	parent: SvelteNode | null;
}

interface SvelteText extends SvelteNode {
	value: string;
}

interface SvelteAttribute extends SvelteNode {
	key: { name: string };
	value: Array<SvelteNode & { value?: string }>;
}

interface SvelteElement extends SvelteNode {
	startTag: { attributes: SvelteAttribute[] };
}

interface SvelteMustacheTag extends SvelteNode {
	kind: 'text' | 'raw';
	expression: Expression;
}

interface Expression extends SvelteNode {
	value?: unknown;
	quasis?: Array<SvelteNode & { value: { cooked: string | null } }>;
	consequent?: Expression;
	alternate?: Expression;
	left?: Expression;
	right?: Expression;
}

interface PropsDeclarator extends SvelteNode {
	id: { type: string; properties?: PropertyPattern[] };
	init: { type: string; callee?: { name?: string } } | null;
}

interface PropertyPattern {
	key: { type: string; name?: string };
	value: { type: string; right?: Expression };
}

const userFacingNames = new Set([
	'alt',
	'aria-description',
	'aria-label',
	'eyebrow',
	'label',
	'message',
	'placeholder',
	'title'
]);

const hasLetter = /\p{L}/u;

function isNonTranslatable(node: SvelteNode | null): boolean {
	for (let current = node; current; current = current.parent) {
		if (current.type !== 'SvelteElement') continue;
		const attributes = (current as SvelteElement).startTag.attributes;
		if (attributes.some((attribute) => attribute.key?.name === 'translate' && isNo(attribute))) {
			return true;
		}
	}
	return false;
}

function isNo(attribute: SvelteAttribute): boolean {
	return attribute.value.length === 1 && attribute.value[0].value === 'no';
}

function stringsIn(expression: Expression | undefined): Array<{ node: SvelteNode; text: string }> {
	if (!expression) return [];
	if (expression.type === 'Literal') {
		return typeof expression.value === 'string'
			? [{ node: expression, text: expression.value }]
			: [];
	}
	if (expression.type === 'TemplateLiteral') {
		return (expression.quasis ?? []).map((quasi) => ({
			node: quasi,
			text: quasi.value.cooked ?? ''
		}));
	}
	if (expression.type === 'ConditionalExpression') {
		return [...stringsIn(expression.consequent), ...stringsIn(expression.alternate)];
	}
	if (expression.type === 'LogicalExpression') {
		return [...stringsIn(expression.left), ...stringsIn(expression.right)];
	}
	return [];
}

function handle<T>(callback: (node: T) => void) {
	return (node: Rule.Node) => callback(node as unknown as T);
}

export const noHardcodedText: Rule.RuleModule = {
	meta: {
		type: 'problem',
		schema: [],
		messages: {
			text: 'Hard-coded text "{{text}}". Use a message, or mark text that must not be translated with translate="no".',
			attribute:
				'Hard-coded {{name}} "{{text}}". Use a message, or mark it with translate="no" on the element.',
			prop: 'Hard-coded default for {{name}} "{{text}}". Use a message for the default.'
		}
	},
	create(context) {
		function report(
			node: SvelteNode,
			messageId: 'text' | 'attribute' | 'prop',
			text: string,
			name?: string
		) {
			if (!hasLetter.test(text)) return;
			context.report({
				node: node as unknown as Rule.Node,
				messageId,
				data: { text: text.trim(), name: name ?? '' }
			});
		}

		return {
			SvelteText: handle<SvelteText>((node) => {
				if (node.parent?.type === 'SvelteStyleElement' || isNonTranslatable(node)) return;
				report(node, 'text', node.value);
			}),
			SvelteAttribute: handle<SvelteAttribute>((node) => {
				if (!userFacingNames.has(node.key.name) || isNonTranslatable(node)) return;
				for (const part of node.value) {
					if (part.type === 'SvelteLiteral')
						report(part, 'attribute', part.value ?? '', node.key.name);
				}
			}),
			SvelteMustacheTag: handle<SvelteMustacheTag>((node) => {
				if (node.kind !== 'text' || isNonTranslatable(node)) return;
				const attribute =
					node.parent?.type === 'SvelteAttribute' ? (node.parent as SvelteAttribute) : null;
				if (attribute && !userFacingNames.has(attribute.key.name)) return;
				for (const { node: stringNode, text } of stringsIn(node.expression)) {
					if (attribute) report(stringNode, 'attribute', text, attribute.key.name);
					else report(stringNode, 'text', text);
				}
			}),
			VariableDeclarator: handle<PropsDeclarator>((node) => {
				if (node.init?.type !== 'CallExpression' || node.init.callee?.name !== '$props') return;
				for (const property of node.id.properties ?? []) {
					const name = property.key.name;
					if (!name || !userFacingNames.has(name) || property.value.type !== 'AssignmentPattern')
						continue;
					for (const { node: stringNode, text } of stringsIn(property.value.right)) {
						report(stringNode, 'prop', text, name);
					}
				}
			})
		};
	}
};
