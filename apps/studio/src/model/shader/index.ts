/**
 * WGSL shader code editor models (M1c-B3 "editor", docs/dev/M1c-B3.md §3):
 * spans, directive scanning, starter templates, reflect scheduling, build
 * status, per-node persistence and apply rules. Pure: no React, no store, no
 * CodeMirror (the views own the editor instance).
 */
export * from './spans';
export * from './directives';
export * from './templates';
export * from './reflect';
export * from './status';
export * from './persist';
export * from './apply';
export * from './prelude';
export {
  type ShaderBuildState,
  type ShaderEnableParams,
  type ShaderEnableResult,
  type ShaderNodeStatus,
  type ShaderReflectParams,
  type ShaderReflectResult,
  type ShaderStatusParams,
  type ShaderStatusResult,
  type SourceSpan,
} from '@/gen/proto';
