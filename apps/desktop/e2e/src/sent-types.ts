import path from 'node:path';
import ts from 'typescript';

/** A value that the app sent, and the type that it should have. */
export interface Sent {
	type: string;
	value: unknown;
}

/** What TypeScript says about these values, each written out as the type that it should have. */
export function problemsOf(sent: Sent[]): string[] {
	const lines = [
		"import type { AppInterfaces } from '@streamline/components/host-api';",
		...sent.map(({ type, value }) => `(${JSON.stringify(value)}) satisfies ${type};`)
	];
	// It isn't on the disk. In this folder it finds the package.
	const fileName = path.join(import.meta.dirname, 'what-the-app-sent.ts');
	const options: ts.CompilerOptions = {
		target: ts.ScriptTarget.ES2024,
		module: ts.ModuleKind.NodeNext,
		strict: true,
		noEmit: true,
		skipLibCheck: true,
		types: []
	};
	const host = ts.createCompilerHost(options);
	const { getSourceFile, fileExists } = host;
	host.fileExists = (name) => name === fileName || fileExists(name);
	host.getSourceFile = (name, ...others) =>
		name === fileName
			? ts.createSourceFile(name, lines.join('\n'), ts.ScriptTarget.ES2024)
			: getSourceFile(name, ...others);
	return ts.getPreEmitDiagnostics(ts.createProgram([fileName], options, host)).map((problem) => {
		const line = problem.file?.getLineAndCharacterOfPosition(problem.start ?? 0).line ?? 0;
		return `${ts.flattenDiagnosticMessageText(problem.messageText, '\n')}\n${lines[line]}`;
	});
}

/** The fields in all these values, such as `.currentSong.artist`, that were null every time. */
export function fieldsWithoutValue(sent: Sent[]): string[] {
	const fields = new Map<string, boolean>();
	const look = (place: string, value: unknown) => {
		if (Array.isArray(value)) value.forEach((item) => look(`${place}[]`, item));
		else if (typeof value === 'object' && value !== null) {
			for (const [name, inside] of Object.entries(value)) {
				const field = `${place}.${name}`;
				fields.set(field, fields.get(field) || inside !== null);
				look(field, inside);
			}
		}
	};
	for (const { type, value } of sent) look(type.replace(/^Partial<(.*)>$/, '$1'), value);
	return [...fields].filter(([, hasValue]) => !hasValue).map(([field]) => field);
}
