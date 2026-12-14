#pragma once
#include "quic.h"
#include <vector>

#include "base/functional/callback.h"
#include "crypto/hash.h"
#include "net/base/net_errors.h"
#include "net/base/network_anonymization_key.h"
#include "net/cert/asn1_util.h"
#include "net/cert/cert_verifier.h"
#include "net/cert/x509_util.h"
#include "net/http/transport_security_state.h"
#include "net/quic/crypto/proof_verifier_chromium.h"

namespace {
// Delegate trust, name and pin policy to the caller. Chromium verifies TLS proofs.
struct PeerVerifier final : net::CertVerifier {
  const CheeseQuicOptions* options = nullptr;
  net::TransportSecurityState security;
  int Verify(const RequestParams& params,
             net::CertVerifyResult* result,
             net::CompletionOnceCallback,
             std::unique_ptr<Request>*,
             const net::NetLogWithSource&) override;
  void Verify2QwacBinding(
      const std::string&,
      const std::string&,
      const scoped_refptr<net::X509Certificate>&,
      base::OnceCallback<void(const scoped_refptr<net::X509Certificate>&)> cb,
      const net::NetLogWithSource&) override;
  void SetConfig(const Config&) override {}
  void AddObserver(Observer*) override {}
  void RemoveObserver(Observer*) override {}
};

int PeerVerifier::Verify(const RequestParams& params,
                            net::CertVerifyResult* result,
                            net::CompletionOnceCallback,
                            std::unique_ptr<Request>*,
                            const net::NetLogWithSource&) {
  const auto& cert = params.certificate();
  result->Reset();
  std::vector<CheeseBytes> chain;
  for (const auto& buffer : cert->cert_buffers()) {
    auto der = net::x509_util::CryptoBufferAsStringPiece(buffer.get());
    chain.push_back({reinterpret_cast<const uint8_t*>(der.data()), der.size()});
  }
  if (chain.empty() || !options->verify(options->context, chain.data(), chain.size()))
    return net::ERR_CERT_INVALID;
  for (const auto& buffer : cert->cert_buffers()) {
    std::string_view spki;
    if (!net::asn1::ExtractSPKIFromDERCert(
            net::x509_util::CryptoBufferAsStringPiece(buffer.get()), &spki))
      return net::ERR_CERT_INVALID;
    result->public_key_hashes.push_back(crypto::hash::Sha256(spki));
  }
  result->verified_cert = cert;
  return net::OK;
}

void PeerVerifier::Verify2QwacBinding(
    const std::string&,
    const std::string&,
    const scoped_refptr<net::X509Certificate>&,
    base::OnceCallback<void(const scoped_refptr<net::X509Certificate>&)> cb,
    const net::NetLogWithSource&) {
  std::move(cb).Run(nullptr);
}
}  // namespace
