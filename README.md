# xmip-core-logic-soap

The `soap` logic technology, a technology of
[xmip-core-logic](https://github.com/xmip-io/xmip-core-logic): an Envelope on HTTP (Hypertext Transfer Protocol): the Body's first child names the operation and is the XML (Extensible Markup Language) arguments; a result or a Fault goes back inside an Envelope, in the version that arrived.

SOAP 1.1 and 1.2 are read alike; a Send Location speaks the version it is
built with. No WSDL (Web Services Description Language) is read: the
service is the operation element's namespace.

## Verification

The included workflow is manual-only and calls the versioned shared workflow at
`xmip-io/.github@v1`.
