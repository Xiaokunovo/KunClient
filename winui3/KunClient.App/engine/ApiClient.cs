// ─────────────────────────────────────────────────────────────────────────────
//  ApiClient —— v2 接口客户端（C# 移植，对齐 Qt kc/net/ApiClient.{h,cpp}）
//
//  协议（与服务端 server.js 的 sigGuard 逐字对应，改任何一处都要两边同时改）：
//    ① POST /api/v2/client/handshake  → { sid, secret, expiresIn, serverTime, enc? }
//       secret 只在内存，不落盘；enc 为 A256GCM 时派生双向子密钥。
//    ② 每个请求带四个头：X-Sig-Sid / X-Sig-Ts / X-Sig-Nonce / X-Sig
//         X-Sig = base64(HMAC-SHA256(secret, ts + "\n" + nonce + "\n" + METHOD + "\n" +
//                                       path + "\n" + sha256hex(rawBody)))
//       🔴 头名必须是 X-Sig-*（不是 X-KC-*）：写错不会报签名无效，而是服务端
//          直接 SIG_REQUIRED「客户端版本过旧」（2026-11-02 实测踩过）。
//    ③ 时间戳窗口 ±5min：握手时记下 serverTime 与本机时间的差，之后签名用校正时间。
//
//  报文体加密（A256GCM）：salt=sid(utf8)，info= "kunclient-enc-v1/c2s" | "…/s2c"，
//  AAD = "KunClient-ENC-v1"，12 字节随机 IV，信封 {"enc":"A256GCM","v":1,"iv","data"}。
//  握手响应未带 enc 字段（旧服务端）时自动退回明文，无需调用方处理。
//
//  🔴 UA 必带（KunClient/<ver>）：服务端版本闸门 / download_guard / CF 规则都看它。
//  🔴 30s 无传输超时：没有它，一条半开连接会让请求永不返回。
// ─────────────────────────────────────────────────────────────────────────────
using System.Net;
using System.Net.Http;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace KunClient.WinUI.Engine;

internal sealed class ApiClient
{
    private const string UserAgent = "KunClient/2.4.0";
    private static readonly byte[] Aad = Encoding.ASCII.GetBytes("KunClient-ENC-v1");
    private static readonly byte[] InfoC2s = Encoding.ASCII.GetBytes("kunclient-enc-v1/c2s");
    private static readonly byte[] InfoS2c = Encoding.ASCII.GetBytes("kunclient-enc-v1/s2c");

    public sealed class ApiResult
    {
        public bool Ok;
        public int HttpStatus;
        public byte[] Body = Array.Empty<byte>();
        public string Error = string.Empty;    ///< 失败原因（中文，可直接展示）
        public string ErrorCode = string.Empty; ///< 服务端 code 字段（SIG_* / TOKEN_INVALID…）
    }

    private readonly HttpClient _http;
    private string _baseUrl = string.Empty;
    private string _sid = string.Empty;
    private byte[] _secret = Array.Empty<byte>();
    private long _serverSkewMs;
    private long _secretExpiresAtMs;
    private string _authHeader = string.Empty;

    private bool _encEnabled = true;
    private bool _encAvailable;
    private byte[] _encKeyC2S = Array.Empty<byte>();
    private byte[] _encKeyS2C = Array.Empty<byte>();

    public bool EncryptionActive => _encEnabled && _encAvailable
        && _encKeyC2S.Length == 32 && _encKeyS2C.Length == 32;

    public ApiClient()
    {
        _http = new HttpClient { Timeout = TimeSpan.FromSeconds(30) };
    }

    public void SetBaseUrl(string baseUrl)
    {
        _baseUrl = (baseUrl ?? string.Empty).TrimEnd('/');
    }

    public bool SignedIn => _sid.Length > 0 && _secret.Length > 0;

    public void SetAuthToken(string authorizationHeaderValue)
        => _authHeader = (authorizationHeaderValue ?? string.Empty).Trim();

    private long CorrectedNowMs()
        => DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() + _serverSkewMs;

    private static string Sha256HexOf(byte[] data) => QtCrypto.Sha256HexLower(data);

    private static string MakeNonce()
    {
        byte[] raw = new byte[16];
        RandomNumberGenerator.Fill(raw);
        return Convert.ToHexString(raw).ToLowerInvariant();
    }

    private static HttpRequestMessage NewRequest(HttpMethod method, string url)
    {
        var req = new HttpRequestMessage(method, url);
        req.Headers.UserAgent.ParseAdd(UserAgent);
        return req;
    }

    // ── 握手 ────────────────────────────────────────────────────────────────

    /// <summary>握手（拿 sid + secret + enc 能力）。失败时 error 是中文原因。</summary>
    public async Task<(bool Ok, string Error)> HandshakeAsync()
    {
        if (_baseUrl.Length == 0) return (false, "服务器地址为空");

        long localSentMs = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
        try
        {
            using var req = NewRequest(HttpMethod.Post, _baseUrl + "/api/v2/client/handshake");
            req.Headers.TryAddWithoutValidation("Content-Type", "application/json");
            req.Content = new StringContent("{}", Encoding.UTF8, "application/json");

            using HttpResponseMessage resp = await _http.SendAsync(req).ConfigureAwait(false);
            int status = (int)resp.StatusCode;
            byte[] body = await resp.Content.ReadAsByteArrayAsync().ConfigureAwait(false);

            if (!resp.IsSuccessStatusCode)
            {
                return (false, status == 429
                    ? "请求太频繁，请稍后再试"
                    : $"无法连接服务器（HTTP {status}），请稍后重试");
            }

            JsonObject root;
            try { root = JsonNode.Parse(body) as JsonObject ?? new JsonObject(); }
            catch { return (false, "服务器返回格式异常"); }

            if (root["success"]?.GetValue<bool>() != true)
            {
                string? msg = root["message"]?.GetValue<string>();
                return (false, string.IsNullOrEmpty(msg) ? "握手失败" : msg);
            }

            JsonObject data = root["data"] as JsonObject ?? new JsonObject();
            _sid = data["sid"]?.GetValue<string>() ?? string.Empty;
            string secretHex = data["secret"]?.GetValue<string>() ?? string.Empty;

            // 🔴 签名口径（与 Qt ApiClient 逐字一致）：secret **原样**作为 UTF-8 字节参与 HMAC，
            //    不是 hex 解码后的二进制。HKDF 派生用的 ikm 才是 hex(secret)。
            //    两者用同一个混淆 → 服务端 SIG_INVALID（看似「签名错」实则密钥口径错）。
            _secret = Encoding.UTF8.GetBytes(secretHex);

            // ── 报文体加密能力协商 + 子密钥派生（HKDF-SHA256，salt=sid）─────────
            _encAvailable = false;
            _encKeyC2S = Array.Empty<byte>();
            _encKeyS2C = Array.Empty<byte>();
            if (data["enc"] is JsonObject enc &&
                (enc["alg"]?.GetValue<string>() ?? "") == "A256GCM")
            {
                // ikm = hex(secret) 解码（与 Qt 的 fromHex 一致），必须 32 字节
                byte[] ikm;
                try { ikm = Convert.FromHexString(secretHex); }
                catch (FormatException) { ikm = Array.Empty<byte>(); }
                if (ikm.Length != 32)
                    return (false, "服务器加密会话初始化失败");

                byte[] sidBytes = Encoding.UTF8.GetBytes(_sid);
                _encKeyC2S = QtCrypto.HkdfSha256(ikm, sidBytes, InfoC2s, 32);
                _encKeyS2C = QtCrypto.HkdfSha256(ikm, sidBytes, InfoS2c, 32);
                _encAvailable = _encKeyC2S.Length == 32 && _encKeyS2C.Length == 32;
                if (!_encAvailable) return (false, "服务器加密会话初始化失败");
            }

            long expiresIn = (long)(data["expiresIn"]?.GetValue<double>() ?? 0);
            long serverTime = (long)(data["serverTime"]?.GetValue<double>() ?? 0);

            // 🔴 时钟偏差校正：服务端只接受 ±5min 内的时间戳，本机时钟不准会直接 401 SIG_EXPIRED
            if (serverTime > 0) _serverSkewMs = serverTime - localSentMs;
            long expiresAt = CorrectedNowMs() + expiresIn * 1000;
            _secretExpiresAtMs = expiresAt;

            if (_sid.Length == 0 || _secret.Length == 0)
                return (false, "服务器未下发签名会话");

            return (true, string.Empty);
        }
        catch (TaskCanceledException)
        {
            return (false, "连接服务器超时，请检查网络后重试");
        }
        catch (HttpRequestException ex) when (IsDnsFailure(ex))
        {
            return (false, "找不到服务器，请检查网络连接");
        }
        catch (HttpRequestException ex) when (IsTlsFailure(ex))
        {
            return (false, "安全连接（HTTPS）建立失败，请检查系统时间是否正确，或稍后重试");
        }
        catch (HttpRequestException)
        {
            return (false, "连接被服务器或网络设备中断，请检查网络后重试");
        }
    }

    private static bool IsDnsFailure(HttpRequestException ex)
    {
        string m = ex.Message;
        return m.Contains("name resolution", StringComparison.OrdinalIgnoreCase)
            || m.Contains("no such host", StringComparison.OrdinalIgnoreCase)
            || m.Contains("找不到", StringComparison.OrdinalIgnoreCase)
            || m.Contains("host name", StringComparison.OrdinalIgnoreCase);
    }

    private static bool IsTlsFailure(HttpRequestException ex)
    {
        string m = ex.Message;
        return m.Contains("SSL", StringComparison.OrdinalIgnoreCase)
            || m.Contains("TLS", StringComparison.OrdinalIgnoreCase)
            || m.Contains("certificate", StringComparison.OrdinalIgnoreCase)
            || m.Contains("secure", StringComparison.OrdinalIgnoreCase);
    }

    // ── 签名 ────────────────────────────────────────────────────────────────

    private void SignRequest(HttpRequestMessage req, string method, string path, byte[] rawBody)
    {
        if (!SignedIn) return;

        string ts = CorrectedNowMs().ToString();
        string nonce = MakeNonce();
        // 🔴 与 server.js sigGuard 逐字对应：ts / nonce / METHOD / path / bodyHash，\n 分隔
        string toSign = ts + "\n" + nonce + "\n" + method + "\n" + path + "\n" + Sha256HexOf(rawBody);
        string mac = Convert.ToBase64String(QtCrypto.HmacSha256(_secret, Encoding.UTF8.GetBytes(toSign)));

        req.Headers.TryAddWithoutValidation("X-Sig-Sid", _sid);
        req.Headers.TryAddWithoutValidation("X-Sig-Ts", ts);
        req.Headers.TryAddWithoutValidation("X-Sig-Nonce", nonce);
        req.Headers.TryAddWithoutValidation("X-Sig", mac);
    }

    private void ApplyAuthHeader(HttpRequestMessage req)
    {
        // 🔴 与签名请求分开：签名可能因未握手而跳过，但 token 该带还是要带
        if (_authHeader.Length > 0)
            req.Headers.TryAddWithoutValidation("Authorization", _authHeader);
    }

    // ── 体加密 ───────────────────────────────────────────────────────────────

    /// <summary>把明文 JSON 封成 AES-256-GCM 信封；失败时 error 为中文原因。</summary>
    private bool SealRequestBody(byte[] plaintext, out byte[] wireBody, out string error)
    {
        wireBody = plaintext;
        error = string.Empty;

        byte[] iv = new byte[12];
        RandomNumberGenerator.Fill(iv);
        byte[] sealedBytes = QtCrypto.AesGcmSeal(_encKeyC2S, iv, plaintext, Aad);

        JsonObject envelope = new()
        {
            ["enc"] = "A256GCM",
            ["v"] = 1,
            ["iv"] = Convert.ToBase64String(iv),
            ["data"] = Convert.ToBase64String(sealedBytes),
        };
        wireBody = Encoding.UTF8.GetBytes(envelope.ToJsonString(CompactOptions));
        return true;
    }

    /// <summary>响应体是 GCM 信封时解密；明文 JSON / HTML / 二进制原样返回。</summary>
    private bool OpenResponseBody(byte[] raw, out byte[] plaintext, out string error)
    {
        plaintext = raw;
        error = string.Empty;
        if (!EncryptionActive) return true;

        // 不含 enc 字段的原样返回（错误页 / 公开接口 / 旧服务端都不受影响）
        JsonNode? node = null;
        try { node = JsonNode.Parse(raw); } catch { return true; }
        if (node is not JsonObject envelope) return true;
        if ((envelope["enc"]?.GetValue<string>() ?? "") != "A256GCM") return true;

        byte[] iv, data;
        try
        {
            iv = Convert.FromBase64String(envelope["iv"]?.GetValue<string>() ?? string.Empty);
            data = Convert.FromBase64String(envelope["data"]?.GetValue<string>() ?? string.Empty);
        }
        catch (FormatException)
        {
            error = "服务器响应格式异常，请重新连接后重试";
            return false;
        }
        if (iv.Length != 12 || data.Length < 16)
        {
            error = "服务器响应格式异常，请重新连接后重试";
            return false;
        }
        if (!QtCrypto.AesGcmOpen(_encKeyS2C, iv, data, Aad, out byte[] decoded))
        {
            // 不把 CNG 内部状态抛给用户；重新握手通常能解决（会话密钥 / 时钟问题）
            error = "响应解密失败，请重新连接后重试";
            return false;
        }
        plaintext = decoded;
        return true;
    }

    private static readonly JsonSerializerOptions CompactOptions = new()
    {
        Encoder = System.Text.Encodings.Web.JavaScriptEncoder.UnsafeRelaxedJsonEscaping,
    };

    // ── 请求 ─────────────────────────────────────────────────────────────────

    public async Task<ApiResult> GetAsync(string path)
    {
        using var req = NewRequest(HttpMethod.Get, _baseUrl + path);
        if (EncryptionActive)
        {
            req.Headers.TryAddWithoutValidation("X-Enc", "A256GCM");
            req.Headers.TryAddWithoutValidation("X-Enc-V", "1");
        }
        SignRequest(req, "GET", path, Array.Empty<byte>());
        ApplyAuthHeader(req);
        return await SendAsync(req).ConfigureAwait(false);
    }

    public async Task<ApiResult> PostAsync(string path, byte[] jsonBody)
    {
        using var req = NewRequest(HttpMethod.Post, _baseUrl + path);
        req.Headers.TryAddWithoutValidation("Content-Type", "application/json");

        // 🔴 加密必须在签名之前：sigGuard 对**收到的原始报文**算 sha256，签名覆盖密文信封
        byte[] wireBody = jsonBody;
        if (EncryptionActive)
        {
            if (!SealRequestBody(jsonBody, out wireBody, out string sealError))
                return new ApiResult { Error = string.IsNullOrEmpty(sealError) ? "请求加密失败，请稍后重试" : sealError };

            req.Headers.TryAddWithoutValidation("X-Enc", "A256GCM");
            req.Headers.TryAddWithoutValidation("X-Enc-V", "1");
        }
        req.Content = new ByteArrayContent(wireBody);
        req.Content.Headers.ContentType = new System.Net.Http.Headers.MediaTypeHeaderValue("application/json") { CharSet = "utf-8" };

        SignRequest(req, "POST", path, wireBody);
        ApplyAuthHeader(req);
        return await SendAsync(req).ConfigureAwait(false);
    }

    private async Task<ApiResult> SendAsync(HttpRequestMessage req)
    {
        ApiResult r = new();
        try
        {
            using HttpResponseMessage resp = await _http.SendAsync(req).ConfigureAwait(false);
            r.HttpStatus = (int)resp.StatusCode;
            byte[] raw = await resp.Content.ReadAsByteArrayAsync().ConfigureAwait(false);

            if (!OpenResponseBody(raw, out byte[] plain, out string decodeError))
            {
                r.Ok = false;
                r.Error = decodeError;
                return r;
            }

            r.Body = plain;
            r.Ok = resp.IsSuccessStatusCode;
            if (!r.Ok)
            {
                FillErrorFromBody(r);
                if (r.Error.Length == 0)
                    r.Error = $"请求失败（HTTP {r.HttpStatus}），请稍后重试";
            }
            return r;
        }
        catch (TaskCanceledException)
        {
            r.Error = "连接服务器超时，请检查网络后重试";
            return r;
        }
        catch (HttpRequestException ex) when (IsDnsFailure(ex))
        {
            r.Error = "找不到服务器，请检查网络连接";
            return r;
        }
        catch (HttpRequestException ex) when (IsTlsFailure(ex))
        {
            r.Error = "安全连接（HTTPS）建立失败，请检查系统时间是否正确，或稍后重试";
            return r;
        }
        catch (HttpRequestException)
        {
            r.Error = "连接被服务器或网络设备中断，请检查网络后重试";
            return r;
        }
    }

    private static void FillErrorFromBody(ApiResult r)
    {
        try
        {
            if (JsonNode.Parse(r.Body) is not JsonObject o) return;
            string? code = o["code"]?.GetValue<string>();
            string? msg = o["message"]?.GetValue<string>();
            if (!string.IsNullOrEmpty(code)) r.ErrorCode = code;
            if (!string.IsNullOrEmpty(msg)) r.Error = msg;
        }
        catch { /* 非 JSON 错误页：保留兜底文案 */ }
    }
}
