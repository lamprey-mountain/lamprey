/// <reference no-default-lib="true"/>
/// <reference lib="es2024" />
/// <reference path="./http.d.ts" />

export { };

type LogFn = (content: string, metadata: Record<string, string>) => void;

declare global {
  const log: {
    debug: LogFn;
    info: LogFn;
    warn: LogFn;
    error: LogFn;
  }

  interface AbortSignalEvent {
    readonly type: "abort";
    readonly target: AbortSignal;
    readonly currentTarget: AbortSignal;
    readonly bubbles: false;
    readonly cancelable: false;
    readonly defaultPrevented: boolean;
    readonly timeStamp: number;
  }

  type AbortSignalEventListener = (this: AbortSignal, event: AbortSignalEvent) => void;
  type AbortSignalEventListenerObject = {
    handleEvent(event: AbortSignalEvent): void;
  };

  class AbortSignal {
    static abort(reason?: unknown): AbortSignal;
    static timeout(milliseconds: number): AbortSignal;
    static any(signals: Iterable<AbortSignal>): AbortSignal;

    readonly aborted: boolean;
    readonly reason: unknown;
    onabort: AbortSignalEventListener | null;

    addEventListener(
      type: "abort",
      callback: AbortSignalEventListener | AbortSignalEventListenerObject,
      options?: boolean | { once?: boolean },
    ): void;
    removeEventListener(
      type: "abort",
      callback: AbortSignalEventListener | AbortSignalEventListenerObject,
    ): void;
    dispatchEvent(event: AbortSignalEvent): boolean;
    throwIfAborted(): void;
  }

  class AbortController {
    constructor();
    readonly signal: AbortSignal;
    abort(reason?: unknown): void;
  }

  type AlgorithmIdentifier = string | { name: string };
  type KeyFormat = "raw" | "spki" | "pkcs8" | "jwk";
  type KeyType = "secret" | "private" | "public";
  type KeyUsage =
    | "encrypt"
    | "decrypt"
    | "sign"
    | "verify"
    | "deriveKey"
    | "deriveBits"
    | "wrapKey"
    | "unwrapKey";

  interface JsonWebKey {
    [key: string]: unknown;
  }

  interface CryptoKeyPair {
    privateKey: CryptoKey;
    publicKey: CryptoKey;
  }

  class CryptoKey {
    private constructor();
    readonly algorithm: { name: string; [key: string]: unknown };
    readonly extractable: boolean;
    readonly type: KeyType;
    readonly usages: KeyUsage[];
  }

  class SubtleCrypto {
    private constructor();
    encrypt(
      algorithm: AlgorithmIdentifier,
      key: CryptoKey,
      data: ArrayBuffer | ArrayBufferView,
    ): Promise<ArrayBuffer>;
    decrypt(
      algorithm: AlgorithmIdentifier,
      key: CryptoKey,
      data: ArrayBuffer | ArrayBufferView,
    ): Promise<ArrayBuffer>;
    sign(
      algorithm: AlgorithmIdentifier,
      key: CryptoKey,
      data: ArrayBuffer | ArrayBufferView,
    ): Promise<ArrayBuffer>;
    verify(
      algorithm: AlgorithmIdentifier,
      key: CryptoKey,
      signature: ArrayBuffer | ArrayBufferView,
      data: ArrayBuffer | ArrayBufferView,
    ): Promise<boolean>;
    digest(
      algorithm: AlgorithmIdentifier,
      data: ArrayBuffer | ArrayBufferView,
    ): Promise<ArrayBuffer>;
    generateKey(
      algorithm: AlgorithmIdentifier,
      extractable: boolean,
      keyUsages: KeyUsage[],
    ): Promise<CryptoKey | CryptoKeyPair>;
    deriveKey(
      algorithm: AlgorithmIdentifier,
      baseKey: CryptoKey,
      derivedKeyType: AlgorithmIdentifier,
      extractable: boolean,
      keyUsages: KeyUsage[],
    ): Promise<CryptoKey>;
    deriveBits(
      algorithm: AlgorithmIdentifier,
      baseKey: CryptoKey,
      length: number,
    ): Promise<ArrayBuffer>;
    importKey(
      format: KeyFormat,
      keyData: ArrayBuffer | ArrayBufferView | JsonWebKey,
      algorithm: AlgorithmIdentifier,
      extractable: boolean,
      keyUsages: KeyUsage[],
    ): Promise<CryptoKey>;
    exportKey(
      format: KeyFormat,
      key: CryptoKey,
    ): Promise<ArrayBuffer | JsonWebKey>;
    wrapKey(
      format: KeyFormat,
      key: CryptoKey,
      wrappingKey: CryptoKey,
      wrapAlgorithm: AlgorithmIdentifier,
    ): Promise<ArrayBuffer>;
    unwrapKey(
      format: KeyFormat,
      wrappedKey: ArrayBuffer | ArrayBufferView,
      unwrappingKey: CryptoKey,
      unwrapAlgorithm: AlgorithmIdentifier,
      unwrappedKeyAlgorithm: AlgorithmIdentifier,
      extractable: boolean,
      keyUsages: KeyUsage[],
    ): Promise<CryptoKey>;
  }

  class Crypto {
    private constructor();
    readonly subtle: SubtleCrypto;
    getRandomValues<T extends ArrayBufferView>(array: T): T;
    randomUUID(): string;
  }

  const crypto: Crypto;

  class Blob {
    constructor(
      parts?: (Blob | ArrayBuffer | ArrayBufferView | string)[],
      options?: { type?: string },
    );

    readonly size: number;
    readonly type: string;

    text(): Promise<string>;
    arrayBuffer(): Promise<ArrayBuffer>;
    bytes(): Promise<Uint8Array>;
    slice(start?: number, end?: number, contentType?: string): Blob;
    stream(): ReadableStream<Uint8Array>;
  }

  class File extends Blob {
    constructor(
      fileBits: (Blob | ArrayBuffer | ArrayBufferView | string)[],
      fileName: string,
      options?: { type?: string; lastModified?: number },
    );

    readonly name: string;
    readonly lastModified: number;
  }

  interface TextEncoderEncodeIntoResult {
    read: number;
    written: number;
  }

  interface TextDecoderOptions {
    fatal?: boolean;
    ignoreBOM?: boolean;
  }

  interface TextDecoderDecodeOptions {
    stream?: boolean;
  }

  class TextEncoder {
    constructor();
    readonly encoding: "utf-8";
    encode(input?: string): Uint8Array;
    encodeInto(source: string, destination: Uint8Array): TextEncoderEncodeIntoResult;
  }

  class TextDecoder {
    constructor(label?: string, options?: TextDecoderOptions);
    readonly encoding: string;
    readonly fatal: boolean;
    readonly ignoreBOM: boolean;
    decode(
      input?: ArrayBuffer | ArrayBufferView,
      options?: TextDecoderDecodeOptions,
    ): string;
  }

  class TextEncoderStream extends TransformStream<string, Uint8Array> {
    constructor();
    readonly encoding: "utf-8";
  }

  class TextDecoderStream extends TransformStream<ArrayBufferView, string> {
    constructor(label?: string, options?: TextDecoderOptions);
    readonly encoding: string;
    readonly fatal: boolean;
    readonly ignoreBOM: boolean;
  }

  interface QueuingStrategy<T = unknown> {
    highWaterMark?: number;
    size?(chunk: T): number;
  }

  interface StreamPipeOptions {
    preventAbort?: boolean;
    preventCancel?: boolean;
    preventClose?: boolean;
  }

  interface UnderlyingSource<R = unknown> {
    start?(controller: ReadableStreamDefaultController<R>): void | PromiseLike<void>;
    pull?(controller: ReadableStreamDefaultController<R>): void | PromiseLike<void>;
    cancel?(reason?: unknown): void | PromiseLike<void>;
  }

  interface UnderlyingByteSource {
    type: "bytes";
    autoAllocateChunkSize?: number;
    start?(controller: ReadableByteStreamController): void | PromiseLike<void>;
    pull?(controller: ReadableByteStreamController): void | PromiseLike<void>;
    cancel?(reason?: unknown): void | PromiseLike<void>;
  }

  interface UnderlyingSink<W = unknown> {
    start?(controller: WritableStreamDefaultController): void | PromiseLike<void>;
    write?(chunk: W, controller: WritableStreamDefaultController): void | PromiseLike<void>;
    close?(): void | PromiseLike<void>;
    abort?(reason?: unknown): void | PromiseLike<void>;
  }

  interface Transformer<I = unknown, O = I> {
    start?(controller: TransformStreamDefaultController<O>): void | PromiseLike<void>;
    transform?(
      chunk: I,
      controller: TransformStreamDefaultController<O>,
    ): void | PromiseLike<void>;
    flush?(controller: TransformStreamDefaultController<O>): void | PromiseLike<void>;
    cancel?(reason?: unknown): void | PromiseLike<void>;
  }

  type ReadableStreamReadResult<T> =
    | { done: false; value: T }
    | { done: true; value?: undefined };

  class ReadableStreamDefaultController<R = unknown> {
    readonly desiredSize: number | null;
    enqueue(chunk: R): void;
    close(): void;
    error(reason?: unknown): void;
  }

  class ReadableStreamDefaultReader<R = unknown> {
    readonly closed: Promise<void>;
    read(): Promise<ReadableStreamReadResult<R>>;
    cancel(reason?: unknown): Promise<void>;
    releaseLock(): void;
  }

  class ReadableStreamBYOBRequest {
    readonly view: Uint8Array;
    respond(bytesWritten: number): void;
    respondWithNewView(view: ArrayBufferView): void;
  }

  class ReadableByteStreamController {
    readonly byobRequest: ReadableStreamBYOBRequest | null;
    readonly desiredSize: number | null;
    enqueue(chunk: ArrayBufferView): void;
    close(): void;
    error(reason?: unknown): void;
  }

  class ReadableStreamBYOBReader {
    readonly closed: Promise<void>;
    read<T extends ArrayBufferView>(view: T): Promise<ReadableStreamReadResult<T>>;
    cancel(reason?: unknown): Promise<void>;
    releaseLock(): void;
  }

  class ReadableStream<R = unknown> implements AsyncIterable<R> {
    constructor(underlyingSource: UnderlyingByteSource, strategy?: QueuingStrategy<ArrayBufferView>);
    constructor(
      underlyingSource?: UnderlyingSource<R>,
      strategy?: QueuingStrategy<R>,
    );

    readonly locked: boolean;
    cancel(reason?: unknown): Promise<void>;
    getReader(options?: { mode?: undefined }): ReadableStreamDefaultReader<R>;
    getReader(options: { mode: "byob" }): ReadableStreamBYOBReader;
    pipeTo(destination: WritableStream<R>, options?: StreamPipeOptions): Promise<void>;
    pipeThrough<T>(
      transform: { readable: ReadableStream<T>; writable: WritableStream<R> },
      options?: StreamPipeOptions,
    ): ReadableStream<T>;
    tee(): [ReadableStream<R>, ReadableStream<R>];
    values(options?: { preventCancel?: boolean }): AsyncIterableIterator<R>;
    [Symbol.asyncIterator](options?: { preventCancel?: boolean }): AsyncIterableIterator<R>;
  }

  class WritableStreamDefaultController {
    readonly desiredSize: number | null;
    readonly signal: undefined;
    error(reason?: unknown): void;
  }

  class WritableStreamDefaultWriter<W = unknown> {
    readonly closed: Promise<void>;
    readonly ready: Promise<void>;
    readonly desiredSize: number | null;
    write(chunk: W): Promise<void>;
    close(): Promise<void>;
    abort(reason?: unknown): Promise<void>;
    releaseLock(): void;
  }

  class WritableStream<W = unknown> {
    constructor(underlyingSink?: UnderlyingSink<W>, strategy?: QueuingStrategy<W>);

    readonly locked: boolean;
    getWriter(): WritableStreamDefaultWriter<W>;
    abort(reason?: unknown): Promise<void>;
  }

  class TransformStreamDefaultController<O = unknown> {
    readonly desiredSize: number | null;
    enqueue(chunk: O): void;
    error(reason?: unknown): void;
    terminate(): void;
  }

  class TransformStream<I = unknown, O = I> {
    constructor(
      transformer?: Transformer<I, O>,
      writableStrategy?: QueuingStrategy<I>,
      readableStrategy?: QueuingStrategy<O>,
    );

    readonly readable: ReadableStream<O>;
    readonly writable: WritableStream<I>;
  }

  class CountQueuingStrategy implements QueuingStrategy {
    constructor(options: { highWaterMark: number });
    readonly highWaterMark: number;
    size(): number;
  }

  class ByteLengthQueuingStrategy implements QueuingStrategy<ArrayBufferView> {
    constructor(options: { highWaterMark: number });
    readonly highWaterMark: number;
    size(chunk: ArrayBufferView): number;
  }

  function atob(encoded: string): string;
  function btoa(binary: string): string;
  const navigator: { readonly userAgent: string };

  class URL {
    constructor(input: string | URL, base?: string | URL);
    static canParse(input: string | URL, base?: string | URL): boolean;
    static parse(input: string | URL, base?: string | URL): URL | null;
    href: string;
    readonly origin: string;
    protocol: string;
    username: string;
    password: string;
    host: string;
    hostname: string;
    port: string;
    pathname: string;
    search: string;
    readonly searchParams: URLSearchParams;
    hash: string;
    toJSON(): string;
    toString(): string;
  }

  type StringPairs = Iterable<readonly [string, string]> | Record<string, string>;

  interface Entries<V> extends Iterable<[string, V]> {
    entries(): IterableIterator<[string, V]>;
    keys(): IterableIterator<string>;
    values(): IterableIterator<V>;
    forEach(callback: (value: V, key: string, parent: this) => void, thisArg?: unknown): void;
  }

  interface URLSearchParams extends Entries<string> {}
  class URLSearchParams {
    constructor(init?: string | StringPairs);
    readonly size: number;
    append(name: string, value: string): void;
    delete(name: string, value?: string): void;
    get(name: string): string | null;
    getAll(name: string): string[];
    has(name: string, value?: string): boolean;
    set(name: string, value: string): void;
    sort(): void;
    toString(): string;
  }

  type URLPatternPart = "protocol" | "username" | "password" | "hostname" | "port" | "pathname" | "search" | "hash";
  type URLPatternInit = Partial<Record<URLPatternPart | "baseURL", string>>;
  type URLPatternInput = string | URLPatternInit;
  type URLPatternOptions = { ignoreCase?: boolean };
  type URLPatternResult = {
    inputs: [URLPatternInput, string?];
  } & Record<URLPatternPart, { input: string; groups: Record<string, string | undefined> }>;

  interface URLPattern extends Readonly<Record<URLPatternPart, string>> {}
  class URLPattern {
    constructor(input?: URLPatternInput, options?: URLPatternOptions);
    constructor(input: string, baseURL: string, options?: URLPatternOptions);
    readonly hasRegExpGroups: boolean;
    test(input?: URLPatternInput, baseURL?: string): boolean;
    exec(input?: URLPatternInput, baseURL?: string): URLPatternResult | null;
  }

  type FormDataEntryValue = string | File;
  interface FormData extends Entries<FormDataEntryValue> {}
  class FormData {
    append(name: string, value: string | Blob): void;
    append(name: string, value: Blob, filename: string): void;
    delete(name: string): void;
    get(name: string): FormDataEntryValue | null;
    getAll(name: string): FormDataEntryValue[];
    has(name: string): boolean;
    set(name: string, value: string | Blob): void;
    set(name: string, value: Blob, filename: string): void;
  }

  type HeadersInit = StringPairs;
  interface Headers extends Entries<string> {}
  class Headers {
    constructor(init?: HeadersInit);
    append(name: string, value: string): void;
    delete(name: string): void;
    get(name: string): string | null;
    getSetCookie(): string[];
    has(name: string): boolean;
    set(name: string, value: string): void;
  }

  type BodyInit = ArrayBuffer | ArrayBufferView | Blob | FormData | URLSearchParams | ReadableStream<Uint8Array> | string;
  interface Body {
    readonly body: ReadableStream<Uint8Array> | null;
    readonly bodyUsed: boolean;
    readonly headers: Headers;
    readonly url: string;
    arrayBuffer(): Promise<ArrayBuffer>;
    blob(): Promise<Blob>;
    bytes(): Promise<Uint8Array>;
    formData(): Promise<FormData>;
    json(): Promise<unknown>;
    text(): Promise<string>;
  }

  type RequestInfo = string | URL | Request;
  type RequestRedirect = "follow" | "error" | "manual";
  interface RequestInit {
    body?: BodyInit | null;
    headers?: HeadersInit;
    method?: string;
    redirect?: RequestRedirect;
    signal?: AbortSignal | null;
  }
  interface Request extends Body {}
  class Request {
    constructor(input: RequestInfo, init?: RequestInit);
    readonly method: string;
    readonly redirect: RequestRedirect;
    readonly signal: AbortSignal;
    clone(): Request;
  }

  interface ResponseInit {
    headers?: HeadersInit;
    status?: number;
    statusText?: string;
  }
  interface Response extends Body {}
  class Response {
    constructor(body?: BodyInit | null, init?: ResponseInit);
    static error(): Response;
    static json(value: unknown, init?: ResponseInit): Response;
    static redirect(url: string | URL, status?: number): Response;
    readonly ok: boolean;
    readonly redirected: boolean;
    readonly status: number;
    readonly statusText: string;
    readonly type: "default" | "basic" | "error";
    clone(): Response;
  }
}
