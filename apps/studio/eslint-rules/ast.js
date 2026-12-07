// @ts-check
/**
 * Small AST helpers shared by the local rules. Nodes are typed loosely as
 * `AnyNode` because the rules also see TypeScript-only and JSX node types that
 * `estree` does not declare; every access is guarded by a `type` check.
 */

/**
 * @typedef {{ type: string, [key: string]: unknown }} AnyNode
 */

/** Placeholder substituted for `${…}` expressions when a template literal is read as text. */
export const EXPR_PLACEHOLDER = '\u0000expr\u0000';

/**
 * @param {unknown} value
 * @returns {value is AnyNode}
 */
export function isNode(value) {
  return typeof value === 'object' && value !== null && typeof (/** @type {AnyNode} */ (value).type) === 'string';
}

/**
 * Text of a string literal or template literal (expressions replaced by
 * `EXPR_PLACEHOLDER`), else `null`.
 * @param {unknown} node
 * @returns {string | null}
 */
export function staticText(node) {
  if (!isNode(node)) return null;
  if (node.type === 'Literal' && typeof node['value'] === 'string') return node['value'];
  if (node.type === 'TemplateLiteral') {
    const quasis = /** @type {Array<{ value: { cooked?: string | null, raw: string } }>} */ (node['quasis']);
    return quasis.map((q) => q.value.cooked ?? q.value.raw).join(EXPR_PLACEHOLDER);
  }
  return null;
}

/**
 * The string-ish leaves a value expression can evaluate to: unwraps
 * conditionals, `a || 'x'`, `a ?? 'x'`, `x as T`, `x satisfies T`, `x!`.
 * @param {unknown} node
 * @returns {AnyNode[]}
 */
export function valueLeaves(node) {
  if (!isNode(node)) return [];
  switch (node.type) {
    case 'ConditionalExpression':
      return [...valueLeaves(node['consequent']), ...valueLeaves(node['alternate'])];
    case 'LogicalExpression':
      return [...valueLeaves(node['left']), ...valueLeaves(node['right'])];
    case 'TSAsExpression':
    case 'TSSatisfiesExpression':
    case 'TSNonNullExpression':
    case 'ParenthesizedExpression':
      return valueLeaves(node['expression']);
    default:
      return [node];
  }
}

/**
 * Static name of an object property key / member property / JSX attribute.
 * @param {unknown} key
 * @param {boolean} computed
 * @returns {string | null}
 */
export function staticName(key, computed) {
  if (!isNode(key)) return null;
  if (!computed && key.type === 'Identifier') return /** @type {string} */ (key['name']);
  if (key.type === 'JSXIdentifier') return /** @type {string} */ (key['name']);
  if (key.type === 'Literal' && typeof key['value'] === 'string') return key['value'];
  if (key.type === 'TemplateLiteral') {
    const quasis = /** @type {unknown[]} */ (key['quasis']);
    if (quasis.length === 1) return staticText(key);
  }
  return null;
}

/**
 * True for string literals that are module specifiers (import/export sources,
 * `import('…')`, `require('…')`), which never carry styling.
 * @param {AnyNode} node
 * @param {AnyNode | null | undefined} parent
 */
export function isModuleSpecifier(node, parent) {
  if (!parent) return false;
  if (
    (parent.type === 'ImportDeclaration' ||
      parent.type === 'ExportAllDeclaration' ||
      parent.type === 'ExportNamedDeclaration' ||
      parent.type === 'ImportExpression' ||
      parent.type === 'TSExternalModuleReference') &&
    (parent['source'] === node || parent['expression'] === node)
  ) {
    return true;
  }
  return (
    parent.type === 'CallExpression' &&
    isNode(parent['callee']) &&
    parent['callee'].type === 'Identifier' &&
    parent['callee']['name'] === 'require'
  );
}

const WRAPPERS = new Set([
  'LogicalExpression',
  'TSAsExpression',
  'TSSatisfiesExpression',
  'TSNonNullExpression',
  'ParenthesizedExpression',
  'JSXExpressionContainer',
]);

/**
 * The name of the style property a value expression is assigned to, looking
 * through value wrappers (`cond ? a : b`, `a ?? b`, `x as T`, `{…}` in JSX):
 * `{ color: v }`, `<rect fill={v} />`, `el.style.color = v`,
 * `style.setProperty('color', v)`. `null` when the value is not a style value.
 * @param {AnyNode} node
 * @returns {string | null}
 */
export function stylePropertyOf(node) {
  /** @type {AnyNode} */
  let child = node;
  let parent = /** @type {AnyNode | null | undefined} */ (node['parent']);
  while (
    parent &&
    (WRAPPERS.has(parent.type) || (parent.type === 'ConditionalExpression' && parent['test'] !== child))
  ) {
    child = parent;
    parent = /** @type {AnyNode | null | undefined} */ (parent['parent']);
  }
  if (!parent) return null;
  switch (parent.type) {
    case 'Property':
      return parent['value'] === child ? staticName(parent['key'], Boolean(parent['computed'])) : null;
    case 'JSXAttribute':
      return parent['value'] === child ? staticName(parent['name'], false) : null;
    case 'AssignmentExpression': {
      const left = parent['left'];
      if (parent['right'] !== child || !isNode(left) || left.type !== 'MemberExpression') return null;
      return staticName(left['property'], Boolean(left['computed']));
    }
    case 'CallExpression': {
      const callee = parent['callee'];
      const args = /** @type {unknown[]} */ (parent['arguments']);
      if (
        isNode(callee) &&
        callee.type === 'MemberExpression' &&
        staticName(callee['property'], Boolean(callee['computed'])) === 'setProperty' &&
        args[1] === child
      ) {
        return staticText(args[0]);
      }
      return null;
    }
    default:
      return null;
  }
}
