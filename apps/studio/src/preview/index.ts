/**
 * `@/preview` — preview streams (07 §5): LXB1 header parse + chunk reassembly
 * (`lxb1.ts`), LZ4 block decode (`lz4.ts`), pixel stream decoding with
 * keyframe/delta-XOR (`pixelDecoder.ts`), live-value payloads
 * (`liveStreams.ts`) and the decode worker (`decodeHost.ts` +
 * `decode.worker.ts`). Pixel geometry, thumbnails and the viewport worker land
 * in wave C.
 *
 * Pure data + workers; never imports the store or views.
 * Owner: engine agent (docs/dev/M1b-frontend.md).
 */
export {
  type AssembledFrame,
  bytesPerPixel,
  createHeader,
  type FrameAllocator,
  freshAllocator,
  HEADER_LEN,
  headerFrameTimeMs,
  headerFrameTimeNs,
  isLxb1Kind,
  LXB1_KIND_NAMES,
  type Lxb1Error,
  Lxb1Flag,
  type Lxb1Header,
  Lxb1Kind,
  type Lxb1KindCode,
  MAX_CHUNK_BYTES,
  MAX_CHUNKS,
  nextSeq,
  parseHeader,
  parsePixelsSubheader,
  PIXELS_SUBHEADER_LEN,
  PixelFormat,
  type PixelFormatCode,
  type PixelFormatName,
  type PixelsSubheader,
  Reassembler,
  type ReassemblerStats,
  reusableAllocator,
  seqDistance,
  type StreamKindName,
} from './lxb1';
export { Lz4Error, lz4DecompressBlock, lz4ErrorName } from './lz4';
export {
  type DecodedPixels,
  type PixelDecodeError,
  type PixelDecoderOptions,
  type PixelDecoderStats,
  type PixelDecodeStatus,
  PixelStreamDecoder,
} from './pixelDecoder';
export {
  type AudioFeatures,
  createAudioFeatures,
  decodeAudio,
  decodeMeters,
  decodeValues,
  type LivePayloadError,
  VALUES_VECTOR_BIT,
  type ValuesSink,
} from './liveStreams';
export {
  createDecodeHost,
  type DecodeHost,
  type DecodedFrameMsg,
  type DecoderInMsg,
  type DecoderOutMsg,
  type DecodeHostOptions,
  type DecodeHostStreamStats,
  type EncodedFrameMsg,
  type ThumbFrameMsg,
} from './decodeHost';
export {
  createThumbScratch,
  fitWindow,
  rasterThumb,
  THUMB_HEIGHT,
  THUMB_WIDTH,
  type ThumbGeometry,
  thumbGeometry,
  type ThumbScratch,
} from './thumbRaster';
export { type DecodeWorkerHandle, spawnDecodeWorker } from './decodeWorkerPort';
export {
  decodeTelemetryFrames,
  encodeTelemetryFrames,
  GPU_NONE,
  GpuTiming,
  type GpuTimingCode,
  gpuNs,
  isKernelEntry,
  isTelemetryError,
  KERNEL_BIT,
  kernelId,
  kernelNode,
  TELEMETRY_HEADER_LEN,
  TELEMETRY_NODE_LEN,
  TELEMETRY_RECORD_LEN,
  TELEMETRY_VERSION,
  type TelemetryDecodeError,
  TelemetryFrameFlag,
  type TelemetryMessage,
  type TelemetryNodeEntry,
  type TelemetryRecord,
} from './telemetryFrames';
