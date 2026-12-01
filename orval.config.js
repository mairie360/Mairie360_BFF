// Read by the CICD action `publish-openapi-rust` on `main`: it generates the client of the published
// `@mairie360/<package>-openapi` package from ./openapi.json (same layout as the Rust APIs: endpoints and models apart).
module.exports = {
  mairie360: {
    input: "./openapi.json",
    output: {
      mode: "split",
      target: "generated/endpoints",
      schemas: "generated/model",
      client: "axios",
      mock: false,
    },
  },
};
