// Chromium net with HTTP/3 bootstrap and raw QUIC streams. All Chromium objects live on the IO thread.
#include <algorithm>
#include <cstring>
#include <deque>
#include <set>
#include "components/cronet/cronet_global_state.h"
#include "net/quic/address_utils.h"
#include "base/feature_list.h"
#include "base/functional/bind.h"
#include "base/strings/string_number_conversions.h"
#include "base/synchronization/waitable_event.h"
#include "base/task/single_thread_task_runner.h"
#include "base/threading/thread.h"
#include "base/time/default_tick_clock.h"
#include "verifier.h"
#include "net/base/connection_endpoint_metadata.h"
#include "net/base/features.h"
#include "net/quic/platform/impl/quic_chromium_clock.h"
#include "net/quic/quic_chromium_alarm_factory.h"
#include "net/quic/quic_chromium_client_session.h"
#include "net/quic/quic_chromium_client_stream_base.h"
#include "net/quic/quic_chromium_connection_helper.h"
#include "net/quic/quic_context.h"
#include "net/quic/quic_crypto_client_config_handle.h"
#include "net/quic/quic_crypto_client_stream_factory.h"
#include "net/quic/quic_server_info.h"
#include "net/socket/socket_performance_watcher.h"
#include "net/socket/udp_client_socket.h"
#include "net/ssl/ssl_config_service_defaults.h"
#include "net/traffic_annotation/network_traffic_annotation.h"
#include "quiche/quic/core/crypto/quic_random.h"
#include "quiche/quic/core/deterministic_connection_id_generator.h"
#include "quiche/quic/core/quic_datagram_queue.h"
#include "quiche/quic/core/quic_tag.h"
#include "quiche/quic/core/quic_utils.h"
#include "quic.h"

namespace {
using namespace quic;

struct Crypto final : net::QuicCryptoClientConfigHandle {
  explicit Crypto(QuicCryptoClientConfig* p) : config(p) {}
  QuicCryptoClientConfig* GetConfig() const override { return config; }
  QuicCryptoClientConfig* config;
};

// The session visits active streams through this Chromium base. Raw streams
// have no DATA frame decoder or QPACK state, including during cancellation.
class RawStream final : public net::QuicChromiumClientStreamBase {
 public:
  using QuicChromiumClientStreamBase::QuicChromiumClientStreamBase;
  void OnDataAvailable() override {}
  void OnBodyAvailable() override { failed = true; }
  void StopReading() override { QuicStream::StopReading(); }
  void OnStreamReset(const QuicRstStreamFrame& f) override {
    QuicStream::OnStreamReset(f);
  }
  void ResetWithError(QuicResetStreamError e) override {
    QuicStream::ResetWithError(e);
  }
  void OnError(int) override { failed = true; }
  bool failed = false;

  int Pull(char* out, size_t cap) {
    iovec region;
    if (sequencer()->GetReadableRegion(&region)) {
      size_t n = std::min(region.iov_len, cap);
      memcpy(out, region.iov_base, n);
      sequencer()->MarkConsumed(n);
      return static_cast<int>(n);
    }
    if (!sequencer()->IsClosed())
      return -1;
    QuicStream::OnFinRead();
    return 0;
  }
};

class NetSession final : public net::QuicChromiumClientSession {
 public:
  using QuicChromiumClientSession::QuicChromiumClientSession;
  void* context;
  void (*wake)(void*);
  void Progress() { wake(context); }
  void OnConnectionClosed(const QuicConnectionCloseFrame& f,
                          ConnectionCloseSource source) override {
    QuicChromiumClientSession::OnConnectionClosed(f, source);
    Progress();
  }
  int status = 0;
  std::set<uint32_t> streams;
  std::deque<std::string> packets;

  bool OnPacket(const QuicReceivedPacket& p,
                const QuicSocketAddress& local,
                const QuicSocketAddress& peer) override {
    bool more = QuicChromiumClientSession::OnPacket(p, local, peer);
    Progress();
    return more;
  }
  HttpDatagramSupport LocalHttpDatagramSupport() override {
    // The application owns the raw QUIC DATAGRAM channel.
    return HttpDatagramSupport::kNone;
  }
  void OnDatagramReceived(absl::string_view data) override {
    QuicSession::OnDatagramReceived(data);
    if (status > 0 && packets.size() < 64)
      packets.emplace_back(data);
  }
  bool ready() const {
    return connection()->connected() &&
           GetHandshakeState() == HANDSHAKE_CONFIRMED;
  }
  int Send(const char* data, size_t len) {
    if (!ready() || status <= 0 || len > GetGuaranteedLargestDatagramPayload())
      return -2;
    if (datagram_queue()->queue_size() >= 16)
      return -1;
    auto buffer = std::make_unique<char[]>(len);
    memcpy(buffer.get(), data, len);
    auto send_status = datagram_queue()->SendOrQueueDatagram(
        quiche::QuicheMemSlice(std::move(buffer), len));
    return send_status == DATAGRAM_STATUS_SUCCESS ||
                   send_status == DATAGRAM_STATUS_BLOCKED
               ? static_cast<int>(len)
               : -2;
  }
  int64_t Open() {
    if (!ready() || status <= 0 || goaway_received())
      return -2;
    if (!ShouldCreateOutgoingBidirectionalStream())
      return connection()->connected() ? -1 : -2;
    auto id = GetNextOutgoingBidirectionalStreamId();
    ActivateStream(std::make_unique<RawStream>(id, this, BIDIRECTIONAL));
    streams.insert(id);
    return id;
  }
  RawStream* Find(uint32_t id) {
    if (!ready() || !streams.contains(id))
      return nullptr;
    auto* stream = static_cast<RawStream*>(GetActiveStream(id));
    return stream && !stream->failed ? stream : nullptr;
  }
};

struct State {
  const QuicClock* clock = QuicChromiumClock::GetInstance();
  scoped_refptr<base::SingleThreadTaskRunner> runner =
      base::SingleThreadTaskRunner::GetCurrentDefault();
  net::QuicChromiumConnectionHelper helper{clock, QuicRandom::GetInstance()};
  net::QuicChromiumAlarmFactory alarms{runner.get(), clock};
  DeterministicConnectionIdGenerator ids{8};
  CheeseQuicOptions callbacks{};
  PeerVerifier verifier;
  net::SSLConfigServiceDefaults ssl;
  std::unique_ptr<QuicCryptoClientConfig> crypto;
  std::unique_ptr<NetSession> session;
  quiche::HttpHeaderBlock headers;
  std::unique_ptr<net::QuicChromiumClientSession::Handle> handle;
  std::unique_ptr<net::QuicChromiumClientStream::Handle> auth;
  quiche::HttpHeaderBlock request;
  bool requested = false;
  base::WeakPtrFactory<State> weak{this};

  void Connected(int code) {
    if (code != net::OK) session->status = -2;
    session->Progress();
  }

  bool Start(const CheeseQuicOptions& options, bool* adopted) {
    using namespace net;
    callbacks.context = options.context;
    callbacks.verify = options.verify;
    verifier.options = &callbacks;
    const uint16_t port = options.port;
    auto address = IPAddress::FromIPLiteral(options.address);
    if (!address) return false;
    IPEndPoint peer(*address, port);
    crypto = std::make_unique<QuicCryptoClientConfig>(
        std::make_unique<ProofVerifierChromium>(
            &verifier, &verifier.security, nullptr, std::set<std::string>{},
            NetworkAnonymizationKey()));
    ConfigureQuicCryptoClientConfig(*crypto);
    auto tls = ssl.GetSSLContextConfig();
    crypto->set_preferred_groups(tls.GetSupportedGroups());
    crypto->set_client_key_shares(tls.GetSupportedGroups(true));
    auto log = NetLogWithSource::Make(NetLogSourceType::NONE);
    auto socket = std::make_unique<UDPClientSocket>(
        DatagramSocket::DEFAULT_BIND, log, handles::kInvalidNetworkHandle);
    int result = socket->AdoptOpenedSocket(peer.GetFamily(), options.socket);
    // In this revision the UDP count limit is checked before taking the
    // descriptor. ConfigureOpenedSocket closes it on subsequent failures.
    *adopted = result != ERR_INSUFFICIENT_RESOURCES;
    if (result != OK || socket->Connect(peer) != OK)
      return false;
    auto* writer = new QuicChromiumPacketWriter(socket.get(), runner.get());
    auto* conn = new QuicConnection(
        QuicUtils::CreateRandomConnectionId(), QuicSocketAddress(),
        ToQuicSocketAddress(peer), &helper, &alarms,
        writer, true, Perspective::IS_CLIENT, {ParsedQuicVersion::RFCv1()},
        ids);
    url::SchemeHostPort dest("https", options.host, port);
    QuicSessionKey key(
        options.host, port, PRIVACY_MODE_DISABLED, ProxyChain::Direct(),
        SessionUsage::kDestination, SocketTag(), NetworkAnonymizationKey(),
        SecureDnsPolicy::kAllow, false, false, handles::kInvalidNetworkHandle);
    auto now = base::TimeTicks::Now();
    // QuicSessionPool normally applies this feature after InitializeQuicConfig.
    auto config = InitializeQuicConfig(QuicParams());
    if (base::FeatureList::IsEnabled(net::features::kTryQuicByDefault)) {
      config.AddConnectionOptionsToSend(
          ParseQuicTagVector(net::features::kQuicOptions.Get()));
    }
    session = std::make_unique<NetSession>(
        conn, std::move(socket), nullptr,
        QuicCryptoClientStreamFactory::GetDefaultFactory(), clock,
        &verifier.security, &ssl, std::unique_ptr<QuicServerInfo>(),
        QuicSessionAliasKey(dest, key), true, false, false,
        handles::kInvalidNetworkHandle, QuicTime::Delta::Zero(), false, false,
        kDefaultIdleSessionMigrationPeriod, 0, kMaxTimeOnNonDefaultNetwork,
        kMaxMigrationsToNonDefaultNetworkOnWriteError,
        kMaxMigrationsToNonDefaultNetworkOnPathDegrading,
        kQuicYieldAfterPacketsRead,
        QuicTime::Delta::FromMilliseconds(kQuicYieldAfterDurationMilliseconds),
        0, config, std::make_unique<Crypto>(crypto.get()), "CONNECTION_UNKNOWN",
        now, now, std::nullopt, base::DefaultTickClock::GetInstance(),
        runner.get(), std::unique_ptr<SocketPerformanceWatcher>(),
        ConnectionEndpointMetadata(), true, false,
        MultiplexedSessionCreationInitiator::kUnknown, log,
        QuicConnectionReuseDetails());
    session->context = options.context;
    session->wake = options.wake;
    writer->set_delegate(session.get());
    session->Initialize();
    session->StartReading();
    if (!conn->connected())
      return false;
    handle = session->CreateHandle(dest);
    int rv = session->CryptoConnect(
        base::BindOnce(&State::Connected, weak.GetWeakPtr()));
    if (rv != ERR_IO_PENDING)
      Connected(rv);
    return rv == OK || rv == ERR_IO_PENDING;
  }

  void Close() {
    weak.InvalidateWeakPtrs();
    auth.reset();
    handle.reset();
    if (session && session->connection()->connected())
      session->connection()->CloseConnection(
          QUIC_NO_ERROR, "done",
          ConnectionCloseBehavior::SEND_CONNECTION_CLOSE_PACKET);
  }
  ~State() { Close(); }

  void Headers(int rv) {
    auto status = headers.find(":status");
    int code = 0;
    if (rv < 0 || status == headers.end() ||
        !base::StringToInt(std::string_view(status->second), &code) ||
        code < 100 || code > 599) {
      session->status = -2;
    } else {
      session->status = code;
    }
    session->Progress();
  }
  void Request(int rv) {
    if (rv != net::OK || !(auth = handle->ReleaseStream()))
      return Headers(net::ERR_FAILED);
    auto h = std::move(request);
    if (auth->WriteHeaders(std::move(h), true, nullptr) < 0)
      return Headers(net::ERR_FAILED);
    rv = auth->ReadInitialHeaders(
        &headers, base::BindOnce(&State::Headers, weak.GetWeakPtr()));
    if (rv != net::ERR_IO_PENDING)
      Headers(rv);
  }
};
}  // namespace

// The worker ABI is synchronous. Borrow Rust buffers only until the IO task
// finishes. The IO thread continues receiving packets between calls.
struct CheeseQuic {
  base::Thread io{"Cheese QUIC"};
  std::unique_ptr<State> state;

  template <typename F>
  int64_t Call(F fn) {
    base::WaitableEvent done;
    int64_t result = -2;
    CHECK(io.task_runner()->PostTask(
        FROM_HERE, base::BindOnce(
                       [](F task, int64_t* value, base::WaitableEvent* event) {
                         *value = task();
                         event->Signal();
                       },
                       std::move(fn), &result, &done)));
    done.Wait();
    return result;
  }

  template <typename F>
  int64_t WithSession(F fn) {
    return Call([&] { return fn(*state->session); });
  }
};

uint32_t cheese_quic_abi() { return 1; }

CheeseQuic* cheese_quic_create(const CheeseQuicOptions* options, bool* adopted) {
  cronet::EnsureInitialized();
  auto n = std::make_unique<CheeseQuic>();
  if (!n->io.StartWithOptions(
          base::Thread::Options(base::MessagePumpType::IO, 0)))
    return nullptr;
  if (!n->Call([&] {
        n->state = std::make_unique<State>();
        if (n->state->Start(*options, adopted))
          return true;
        n->state.reset();
        return false;
      }))
    return nullptr;
  return n.release();
}
void cheese_quic_destroy(CheeseQuic* n) {
  n->Call([&] {
    n->state.reset();
    return 0;
  });
  n->io.Stop();
  delete n;
}
int cheese_quic_ready(CheeseQuic* n) {
  return n->WithSession([](NetSession& s) {
    if (!s.connection()->connected() || s.status < 0) return -2;
    return s.ready() ? 0 : -1;
  });
}
int cheese_quic_status(CheeseQuic* n) {
  return n->WithSession([](NetSession& s) {
    return s.ready() ? (s.status == 0 ? -1 : s.status) : -2;
  });
}
int cheese_quic_post(CheeseQuic* n, const char* authority, const char* path,
                     const char* const* names, const char* const* values, size_t count) {
  return n->WithSession([&](NetSession& s) {
    auto& state = *n->state;
    if (!s.ready() || state.requested || !state.handle) return -2;
    state.requested = true;
    auto& h = state.request;
    h[":method"] = "POST";
    h[":scheme"] = "https";
    h[":authority"] = authority;
    h[":path"] = path;
    for (size_t i = 0; i < count; ++i) h[names[i]] = values[i];
    h["content-length"] = "0";
    int rv = state.handle->RequestStream(
        true, base::BindOnce(&State::Request, state.weak.GetWeakPtr()),
        net::DefineNetworkTrafficAnnotation("cheese_quic_bootstrap",
            "User configured proxy connection. No cookies."));
    if (rv != net::ERR_IO_PENDING) state.Request(rv);
    return s.status < 0 ? -2 : 0;
  });
}
int cheese_quic_header(CheeseQuic* n, const char* key, char* out, size_t cap) {
  return n->WithSession([&](NetSession&) {
    const auto& h = n->state->headers;
    auto it = h.find(key);
    if (it == h.end()) return 0;
    if (it->second.size() > cap) return -2;
    memcpy(out, it->second.data(), it->second.size());
    return static_cast<int>(it->second.size());
  });
}
int cheese_quic_max_datagram(CheeseQuic* n) {
  return n->WithSession([](NetSession& s) {
    return s.ready()
        ? static_cast<int>(s.GetGuaranteedLargestDatagramPayload()) : 0;
  });
}
int64_t cheese_quic_open(CheeseQuic* n) {
  return n->WithSession([](NetSession& s) { return s.Open(); });
}
void cheese_quic_cancel(CheeseQuic* n, uint32_t id) {
  n->WithSession([&](NetSession& s) {
    auto* stream = s.Find(id);
    s.streams.erase(id);
    if (stream && !(stream->fin_sent() && stream->fin_received()))
      stream->Reset(QUIC_STREAM_CANCELLED);
    return 0;
  });
}
int cheese_quic_read(CheeseQuic* n, uint32_t id, char* out, size_t cap) {
  return n->WithSession([&](NetSession& s) {
    auto* stream = s.Find(id);
    return stream && !stream->read_side_closed() ? stream->Pull(out, cap) : -2;
  });
}
int cheese_quic_write(CheeseQuic* n, uint32_t id, const char* data, size_t len) {
  return n->WithSession([&](NetSession& s) {
    auto* stream = s.Find(id);
    if (!stream || stream->write_side_closed() || stream->fin_buffered())
      return -2;
    if (stream->HasBufferedData())
      return -1;
    auto size = std::min<size_t>(len, 16384);
    stream->WriteOrBufferData({data, size}, false, nullptr);
    return static_cast<int>(size);
  });
}
int cheese_quic_flush(CheeseQuic* n, uint32_t id) {
  return n->WithSession([&](NetSession& s) {
    auto* stream = s.Find(id);
    if (!stream)
      return -2;
    return stream->HasBufferedData() ? -1 : 0;
  });
}
int cheese_quic_finish(CheeseQuic* n, uint32_t id) {
  return n->WithSession([&](NetSession& s) {
    auto* stream = s.Find(id);
    if (!stream || stream->write_side_closed() || stream->fin_buffered())
      return -2;
    stream->WriteOrBufferData("", true, nullptr);
    return 0;
  });
}
int cheese_quic_send(CheeseQuic* n, const char* data, size_t len) {
  return n->WithSession([&](NetSession& s) { return s.Send(data, len); });
}
int cheese_quic_recv(CheeseQuic* n, char* out, size_t cap) {
  return n->WithSession([&](NetSession& s) {
    if (!s.ready() || s.status <= 0)
      return -2;
    if (s.packets.empty())
      return -1;
    auto len = s.packets.front().size();
    if (len > cap)
      return -2;
    memcpy(out, s.packets.front().data(), len);
    s.packets.pop_front();
    return static_cast<int>(len);
  });
}
