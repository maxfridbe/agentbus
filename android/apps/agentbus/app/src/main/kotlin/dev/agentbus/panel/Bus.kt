package dev.agentbus.panel

import org.json.JSONArray
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.Base64
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/** What the bus file holds (setup.sh phone): the nodes, a login, the signing keys. */
class Config(
    val nodes: List<String>,
    val user: String,
    val pass: String,
    private val key: String,
    private val workKey: String,
    val workOnly: Boolean,
) {
    val spaces: List<Boolean> get() = if (workOnly) listOf(true) else listOf(false, true)

    /** work has its own key once there is one */
    fun signingKey(work: Boolean): String = if (work && workKey.isNotEmpty()) workKey else key

    companion object {
        fun parse(text: String): Config {
            val v = JSONObject(text)
            val nodes = v.getJSONArray("nodes").let { a -> (0 until a.length()).map { a.getString(it) } }
            val c = Config(nodes, v.getString("user"), v.getString("pass"), v.optString("key"), v.optString("work_key"), v.optString("space_only") == "work")
            require(c.nodes.isNotEmpty() && c.spaces.all { c.signingKey(it).isNotEmpty() }) { "the bus file lacks nodes or a signing key" }
            return c
        }
    }
}

/** A message as the inbox file keeps it. */
data class Entry(val ts: Long, val from: String, val to: String, val body: String, val file: String = "", val fileName: String = "") {
    fun json(): String = JSONObject().put("ts", ts).put("from", from).put("to", to).put("body", body).put("file", file).put("name", fileName).toString()

    companion object {
        fun parse(line: String): Entry? = try {
            val v = JSONObject(line)
            Entry(v.getLong("ts"), v.getString("from"), v.optString("to"), v.getString("body"), v.optString("file"), v.optString("name"))
        } catch (e: Exception) {
            null
        }
    }
}

/** A delivered message whose signature holds. */
class Delivery(val ts: Long, val from: String, val to: String, val body: ByteArray, val fileName: String)

class HttpError(val code: Int, message: String) : Exception(message)

const val EVERYONE = "agent.#"

fun vhost(work: Boolean) = if (work) "work" else "%2F"

fun isPanel(n: String) = n.startsWith("panel.") && n.length > 6 && n.indexOf('.', 6) < 0

fun isInbox(n: String) = isPanel(n) || (n.startsWith("agent.") && n.split('.').size >= 4)

private fun hex(b: ByteArray) = b.joinToString("") { "%02x".format(it) }

fun sha256(b: ByteArray) = hex(MessageDigest.getInstance("SHA-256").digest(b))

/** HMAC-SHA256 over "ts\nrouting_key\nsha256(body)", as rmq_lib.sh signs */
fun sign(key: String, ts: String, routingKey: String, body: ByteArray): String {
    val mac = Mac.getInstance("HmacSHA256")
    mac.init(SecretKeySpec(key.toByteArray(), "HmacSHA256"))
    return hex(mac.doFinal("$ts\n$routingKey\n${sha256(body)}".toByteArray()))
}

/** An AMQP topic pattern (* one word, # any words) against a name */
fun matches(pattern: List<String>, name: List<String>): Boolean {
    if (pattern.isEmpty()) return name.isEmpty()
    val rest = pattern.drop(1)
    if (pattern[0] == "#") return (0..name.size).any { matches(rest, name.drop(it)) }
    return name.isNotEmpty() && (pattern[0] == "*" || pattern[0] == name[0]) && matches(rest, name.drop(1))
}

/** A node as typed: a name or address (port 15672), name:port, or a whole http(s) address */
fun apiBase(node: String): String {
    val n = node.trim().trimEnd('/')
    return when {
        "://" in n -> "$n/api"
        n.count { it == ':' } == 1 -> "http://$n/api"
        ':' in n -> "http://[${n.trim('[', ']')}]:15672/api" // IPv6
        else -> "http://$n:15672/api"
    }
}

/** The bus over the RabbitMQ management API (the Windows panel does the same: winbus.rs). */
class Bus(val config: Config, private val host: String) {
    @Volatile private var last = 0

    val me = "panel.$host"

    /** One call, on the first node that answers (the one that last did, first) */
    private fun api(method: String, path: String, body: JSONObject? = null): String {
        var why: Exception = Exception("no nodes")
        for (i in config.nodes.indices) {
            val n = (last + i) % config.nodes.size
            val c = URL(apiBase(config.nodes[n]) + path).openConnection() as HttpURLConnection
            try {
                c.requestMethod = method
                c.connectTimeout = 3000
                c.readTimeout = 10000
                c.setRequestProperty("Authorization", "Basic " + Base64.getEncoder().encodeToString("${config.user}:${config.pass}".toByteArray()))
                if (body != null) {
                    c.doOutput = true
                    c.setRequestProperty("Content-Type", "application/json")
                    c.outputStream.use { it.write(body.toString().toByteArray()) }
                }
                val code = c.responseCode
                last = n
                // the broker answered: another node would say the same
                if (code >= 300) throw HttpError(code, "${config.nodes[n]}: HTTP $code")
                return c.inputStream.use { it.readBytes().decodeToString() }
            } catch (e: HttpError) {
                throw e
            } catch (e: Exception) {
                why = e
            } finally {
                c.disconnect()
            }
        }
        throw why
    }

    /** Does a node answer and take the login, in each space? Throws with the reason if not. */
    fun check() {
        for (work in config.spaces) {
            try {
                api("GET", "/queues/${vhost(work)}?columns=name")
            } catch (e: HttpError) {
                val space = if (work) "work" else "personal"
                throw Exception(if (e.code == 401) "the user or password is refused" else "$space space: ${e.message}")
            }
        }
    }

    /** This phone's inbox. The broker keeps it an hour unread, so a phone that dozes does not lose its messages. */
    fun declare(work: Boolean) {
        val args = JSONObject().put("x-expires", 3_600_000).put("x-queue-type", "classic").put("agent-host", host).put("agent-dir", "android").put("agent-kind", "user")
        api("PUT", "/queues/${vhost(work)}/$me", JSONObject().put("durable", true).put("auto_delete", false).put("arguments", args))
        api("POST", "/bindings/${vhost(work)}/e/agents/q/$me", JSONObject().put("routing_key", me))
    }

    fun leave(work: Boolean) {
        api("DELETE", "/queues/${vhost(work)}/$me")
    }

    /** What waits in the inbox; unsigned or wrongly signed messages are dropped */
    fun receive(work: Boolean): List<Delivery> {
        val ask = JSONObject().put("count", 20).put("ackmode", "ack_requeue_false").put("encoding", "auto")
        val got = JSONArray(api("POST", "/queues/${vhost(work)}/$me/get", ask))
        return (0 until got.length()).mapNotNull { i ->
            val m = got.getJSONObject(i)
            val payload = m.getString("payload")
            val body = if (m.optString("payload_encoding") == "base64") Base64.getMimeDecoder().decode(payload) else payload.toByteArray()
            val h = m.optJSONObject("properties")?.optJSONObject("headers") ?: return@mapNotNull null
            val ts = h.optString("x-ts")
            if (h.optString("x-sig") != sign(config.signingKey(work), ts, m.getString("routing_key"), body)) return@mapNotNull null
            val kind = h.optString("x-kind")
            Delivery(ts.toLongOrNull() ?: 0, h.optString("x-from"), h.optString("x-pattern"), body, if (kind.startsWith("file:")) kind.substring(5) else "")
        }
    }

    /** The inboxes registered now, this one left out */
    fun inboxes(work: Boolean): List<String> {
        val v = JSONArray(api("GET", "/queues/${vhost(work)}?columns=name"))
        return (0 until v.length()).map { v.getJSONObject(it).getString("name") }.filter { it != me && isInbox(it) }.sorted()
    }

    /** pubsub_pub.sh: signed, to every inbox the pattern matches, and once to the history. How many got it. */
    fun publish(work: Boolean, pattern: String, text: String): Int {
        val body = text.toByteArray()
        val ts = (System.currentTimeMillis() / 1000).toString()
        val plain = text.none { it.isISOControl() && it !in "\t\r\n" }
        fun send(routingKey: String): Boolean {
            val headers = JSONObject().put("x-ts", ts).put("x-sig", sign(config.signingKey(work), ts, routingKey, body)).put("x-from", me).put("x-kind", "text").put("x-pattern", pattern)
            val props = JSONObject().put("delivery_mode", 2).put("content_type", "text/plain").put("timestamp", ts.toLong()).put("headers", headers)
            val req = JSONObject().put("routing_key", routingKey).put("properties", props)
                .put("payload", if (plain) text else Base64.getEncoder().encodeToString(body)).put("payload_encoding", if (plain) "string" else "base64")
            return JSONObject(api("POST", "/exchanges/${vhost(work)}/agents/publish", req)).optBoolean("routed")
        }
        val words = pattern.split('.')
        val sent = inboxes(work).count { matches(words, it.split('.')) && send(it) }
        send("history.$pattern")
        return sent
    }
}
