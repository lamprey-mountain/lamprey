/** Imports and globals refer to the same constructors. */
declare module "lamprey:http" {
  export import Headers = globalThis.Headers;
  export import Request = globalThis.Request;
  export import Response = globalThis.Response;
  export import FormData = globalThis.FormData;
}
