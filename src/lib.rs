#![forbid(unsafe_code)]

//! The SOAP logic technology — a technology of `xmip-core-logic`.
//!
//! An Envelope arrives on HTTP; the first child of its Body names the operation
//! and *is* the arguments, as XML. A result goes back inside an Envelope, a
//! fault inside a Fault. SOAP 1.1 and 1.2 are read alike and answered in the
//! version they came in; a Send Location speaks the version it is built with.
//!
//! The service is the operation element's namespace, and the arguments are
//! typed by the `xml-schema` contract, which every SOAP body satisfies
//! structurally. The `wsdl` contract (`xmip-core-contract-wsdl`) holds a
//! service description sound and to its service, and this technology reads
//! none: an operation is not yet named or its arguments typed by a WSDL.

use std::borrow::Cow;

use codec::xml::tree::{Document, Node};
use contract::ContractId;
use logic::{
    Arrival, Fault, Header, Invocation, Logic, LogicError, OperationName, Outcome, Reply, Request,
};
use stream::{BaseStream, XmipStream};
use xcore::XmipStreamId;

const NS_11: &str = "http://schemas.xmlsoap.org/soap/envelope/";
const NS_12: &str = "http://www.w3.org/2003/05/soap-envelope";

/// Which SOAP.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    V11,
    V12,
}

impl Version {
    const ALL: [Self; 2] = [Self::V11, Self::V12];

    /// As the `soap-version` parameter names it.
    const fn number(self) -> &'static str {
        match self {
            Version::V11 => "1.1",
            Version::V12 => "1.2",
        }
    }

    const fn namespace(self) -> &'static str {
        match self {
            Version::V11 => NS_11,
            Version::V12 => NS_12,
        }
    }

    const fn media_type(self) -> &'static str {
        match self {
            Version::V11 => "text/xml; charset=utf-8",
            Version::V12 => "application/soap+xml; charset=utf-8",
        }
    }

    fn of(namespace: &str) -> Option<Self> {
        match namespace {
            NS_11 => Some(Version::V11),
            NS_12 => Some(Version::V12),
            _ => None,
        }
    }
}

/// The SOAP technology. `version` is what a Send Location speaks and what a
/// reply defaults to when the arrival's version is not known.
#[derive(Debug)]
pub struct Soap {
    version: Version,
}

impl Soap {
    #[must_use]
    pub const fn new(version: Version) -> Self {
        Self { version }
    }
}

impl Default for Soap {
    fn default() -> Self {
        Self::new(Version::V11)
    }
}

/// The operation element of an Envelope: its name, its namespace, the XML it
/// spans, and the SOAP version the Envelope was written in.
struct Body<'a> {
    name: String,
    namespace: String,
    xml: &'a str,
    version: Version,
    fault: Option<Fault>,
}

fn read_body(text: &str) -> Result<Body<'_>, LogicError> {
    let document = Document::parse(text)
        .map_err(|error| LogicError::new(format!("not well-formed XML: {error}")))?;
    let envelope = document.root_element();
    let version = envelope
        .namespace()
        .and_then(Version::of)
        .filter(|_| envelope.local() == "Envelope")
        .ok_or_else(|| LogicError::new("the root is not a SOAP Envelope"))?;
    let body = envelope
        .elements()
        .find(|n| n.local() == "Body")
        .ok_or_else(|| LogicError::new("the Envelope has no Body"))?;
    let operation = body
        .elements()
        .next()
        .ok_or_else(|| LogicError::new("the Body is empty"))?;
    let fault = operation
        .is(Some(version.namespace()), "Fault")
        .then(|| read_fault(operation, version));
    Ok(Body {
        name: operation.local().to_string(),
        namespace: operation.namespace().unwrap_or_default().to_string(),
        xml: &text[operation.range()],
        version,
        fault,
    })
}

fn read_fault(fault: Node<'_>, version: Version) -> Fault {
    let text_of = |path: &[&str]| -> String {
        let mut node = Some(fault);
        for step in path {
            node = node.and_then(|n| n.elements().find(|c| c.local() == *step));
        }
        node.and_then(Node::text)
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    match version {
        Version::V11 => Fault {
            code: text_of(&["faultcode"]),
            message: text_of(&["faultstring"]),
        },
        Version::V12 => Fault {
            code: text_of(&["Code", "Value"]),
            message: text_of(&["Reason", "Text"]),
        },
    }
}

fn envelope(version: Version, inner: &str) -> String {
    format!(
        "<soap:Envelope xmlns:soap=\"{}\"><soap:Body>{inner}</soap:Body></soap:Envelope>",
        version.namespace()
    )
}

fn fault_xml(version: Version, fault: &Fault) -> String {
    match version {
        Version::V11 => format!(
            "<soap:Fault><faultcode>{}</faultcode><faultstring>{}</faultstring></soap:Fault>",
            codec::xml::escape(&fault.code),
            codec::xml::escape(&fault.message)
        ),
        Version::V12 => format!(
            "<soap:Fault><soap:Code><soap:Value>{}</soap:Value></soap:Code>\
             <soap:Reason><soap:Text xml:lang=\"en\">{}</soap:Text></soap:Reason></soap:Fault>",
            codec::xml::escape(&fault.code),
            codec::xml::escape(&fault.message)
        ),
    }
}

fn text_of(stream: &BaseStream) -> Result<&str, LogicError> {
    stream
        .text()
        .map_err(|refused| LogicError::new(refused.to_string()))
}

fn version_parameter(parameters: &[Header]) -> Option<Version> {
    let named = parameters.iter().find(|p| p.name == "soap-version")?;
    Version::ALL
        .into_iter()
        .find(|version| version.number() == named.value)
}

impl Logic for Soap {
    fn technology(&self) -> &'static str {
        "soap"
    }

    fn invocation(&self, arrival: &Arrival<'_>) -> Result<Invocation, LogicError> {
        let text = text_of(arrival.body)?;
        let body = read_body(text)?;
        if body.fault.is_some() {
            return Err(LogicError::new("a Fault is an outcome, not an invocation"));
        }
        let mut parameters = vec![Header::new("soap-version", body.version.number())];
        if let Some(action) = arrival
            .headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(codec::header::SOAP_ACTION))
        {
            parameters.push(Header::new("soap-action", action.value.trim_matches('"')));
        }
        Ok(Invocation {
            operation: OperationName::new(body.namespace, body.name),
            arguments: XmipStream::of(
                arrival.id,
                None,
                BaseStream::new(body.xml.as_bytes().to_vec(), Some(codec::mime::XML.into()))
                    .with_context_of(arrival.body),
            ),
            parameters,
            contract: Some(ContractId("xml-schema".to_string())),
        })
    }

    fn reply(&self, invocation: &Invocation, outcome: &Outcome) -> Result<Reply, LogicError> {
        let version = version_parameter(&invocation.parameters).unwrap_or(self.version);
        let (status, inner) = match outcome {
            Outcome::Result(result) => ("200", Cow::Borrowed(text_of(result)?)),
            Outcome::Fault(fault) => ("500", Cow::Owned(fault_xml(version, fault))),
        };
        Ok(Reply {
            trailers: Vec::new(),
            headers: vec![
                Header::new(":status", status),
                Header::new(codec::header::CONTENT_TYPE, version.media_type()),
            ],
            body: BaseStream::new(
                envelope(version, &inner).into_bytes(),
                Some(version.media_type().into()),
            ),
        })
    }

    fn request(&self, invocation: &Invocation) -> Result<Request, LogicError> {
        let arguments = text_of(&invocation.arguments)?;
        let target = invocation
            .parameters
            .iter()
            .find(|p| p.name == "target")
            .map_or("/", |p| p.value.as_str());
        let mut headers = vec![Header::new(
            codec::header::CONTENT_TYPE,
            self.version.media_type(),
        )];
        if self.version == Version::V11 {
            let OperationName { service, name } = &invocation.operation;
            headers.push(Header::new(
                codec::header::SOAP_ACTION,
                format!("\"{service}/{name}\""),
            ));
        }
        Ok(Request {
            target: target.to_string(),
            method: "POST".to_string(),
            headers,
            body: BaseStream::new(
                envelope(self.version, arguments).into_bytes(),
                Some(self.version.media_type().into()),
            ),
        })
    }

    fn outcome(
        &self,
        _invocation: &Invocation,
        reply: &Reply,
        id: XmipStreamId,
    ) -> Result<Outcome, LogicError> {
        let body = read_body(text_of(&reply.body)?)?;
        Ok(match body.fault {
            Some(fault) => Outcome::Fault(fault),
            None => Outcome::Result(XmipStream::new(
                id,
                body.xml.as_bytes().to_vec(),
                Some(codec::mime::XML.into()),
            )),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: XmipStreamId = XmipStreamId::new(1);

    fn base(text: &str) -> BaseStream {
        BaseStream::new(text.as_bytes().to_vec(), Some(codec::mime::TEXT_XML.into()))
    }

    fn stream(text: &str) -> XmipStream {
        XmipStream::of(ID, None, base(text))
    }

    const ENVELOPE: &str = r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/">
  <soap:Body><o:PlaceOrder xmlns:o="urn:example:orders"><o:sku>X</o:sku></o:PlaceOrder></soap:Body>
</soap:Envelope>"#;

    const INVOKED: &str = "an Envelope should name its operation";
    const REPLIED: &str = "an outcome should be written back";
    const ANSWERED: &str = "an answer should be read";
    const HELD: &str = "a Stream in memory should be held";
    const XML: &str = "the body should be text";

    #[test]
    fn an_envelope_becomes_a_named_operation_with_its_xml() {
        let body = base(ENVELOPE);
        let headers = vec![Header::new(
            codec::header::SOAP_ACTION,
            "\"urn:example:orders/PlaceOrder\"",
        )];
        let arrival = Arrival {
            id: ID,
            target: "/orders",
            method: "POST",
            headers: &headers,
            body: &body,
        };
        let invocation = Soap::default().invocation(&arrival).expect(INVOKED);
        assert_eq!(
            invocation.operation,
            OperationName::new("urn:example:orders", "PlaceOrder")
        );
        let arguments = std::str::from_utf8(invocation.arguments.load().expect(HELD)).expect(XML);
        assert!(arguments.starts_with("<o:PlaceOrder") && arguments.ends_with("</o:PlaceOrder>"));
        assert!(
            invocation
                .parameters
                .iter()
                .any(|p| p.name == "soap-action")
        );
    }

    #[test]
    fn a_result_and_a_fault_go_back_in_the_arrivals_version() {
        let body = base(ENVELOPE.replace(NS_11, NS_12).as_str());
        let arrival = Arrival {
            id: ID,
            target: "/",
            method: "POST",
            headers: &[],
            body: &body,
        };
        let soap = Soap::default();
        let invocation = soap.invocation(&arrival).expect(INVOKED);
        let result = soap
            .reply(
                &invocation,
                &Outcome::Result(stream("<o:Placed xmlns:o=\"urn:example:orders\"/>")),
            )
            .expect(REPLIED);
        let text = std::str::from_utf8(result.body.load().expect(HELD)).expect(XML);
        assert!(text.contains(NS_12) && text.contains("<o:Placed"), "{text}");
        let fault = soap
            .reply(
                &invocation,
                &Outcome::Fault(Fault {
                    code: "soap:Receiver".into(),
                    message: "no stock".into(),
                }),
            )
            .expect(REPLIED);
        let text = std::str::from_utf8(fault.body.load().expect(HELD)).expect(XML);
        assert!(
            text.contains("<soap:Reason>") && text.contains("no stock"),
            "{text}"
        );
        assert!(
            fault
                .headers
                .iter()
                .any(|h| h.name == ":status" && h.value == "500")
        );
    }

    #[test]
    fn a_request_and_its_outcome_round_trip_on_the_send_side() {
        let soap = Soap::new(Version::V11);
        let invocation = Invocation {
            operation: OperationName::new("urn:example:orders", "PlaceOrder"),
            arguments: stream("<o:PlaceOrder xmlns:o=\"urn:example:orders\"/>"),
            parameters: vec![Header::new("target", "/orders")],
            contract: None,
        };
        let request = soap
            .request(&invocation)
            .expect("an invocation should be written as a request");
        assert_eq!(request.method, "POST");
        assert_eq!(request.target, "/orders");
        assert!(
            request
                .headers
                .iter()
                .any(|h| h.name == codec::header::SOAP_ACTION)
        );
        let answered = Reply {
            trailers: Vec::new(),
            headers: vec![],
            body: base(&envelope(
                Version::V11,
                "<o:Placed xmlns:o=\"urn:example:orders\">42</o:Placed>",
            )),
        };
        match soap.outcome(&invocation, &answered, ID).expect(ANSWERED) {
            Outcome::Result(result) => {
                assert!(result.load().expect(HELD).starts_with(b"<o:Placed"));
            }
            Outcome::Fault(fault) => panic!("unexpected fault {fault:?}"),
        }
        let refused = Reply {
            trailers: Vec::new(),
            headers: vec![],
            body: base(&envelope(
                Version::V11,
                &fault_xml(
                    Version::V11,
                    &Fault {
                        code: "soap:Client".into(),
                        message: "bad sku".into(),
                    },
                ),
            )),
        };
        match soap.outcome(&invocation, &refused, ID).expect(ANSWERED) {
            Outcome::Fault(fault) => assert_eq!(
                fault,
                Fault {
                    code: "soap:Client".into(),
                    message: "bad sku".into()
                }
            ),
            Outcome::Result(_) => panic!("expected a fault"),
        }
    }

    #[test]
    fn what_is_not_an_envelope_is_refused() {
        let body = base("<order/>");
        let arrival = Arrival {
            id: ID,
            target: "/",
            method: "POST",
            headers: &[],
            body: &body,
        };
        assert!(Soap::default().invocation(&arrival).is_err());
    }
}
