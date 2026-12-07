package dev.agentbus.panel

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test

class BusTest {
    @Test
    fun signsAsRmqLibDoes() {
        assertEquals("7cfab249b09b59702c5ef6ad92b3717b3210a0da1f16d9180c458b58fec1801a", sign("testkey", "1700000000", "panel.host", "hello".toByteArray()))
    }

    @Test
    fun topicPatterns() {
        fun m(p: String, n: String) = matches(p.split('.'), n.split('.'))
        assertTrue(m("agent.#", "agent.claude.node1.x"))
        assertTrue(m("agent.claude.node1.*", "agent.claude.node1.x"))
        assertFalse(m("agent.claude.node1.*", "agent.codex.node1.x"))
        assertFalse(m("agent.*", "agent.claude.node1.x"))
    }

    @Test
    fun serversAsTyped() {
        assertEquals("http://100.1.2.3:15672/api", apiBase("100.1.2.3"))
        assertEquals("http://node1:8080/api", apiBase("node1:8080"))
        assertEquals("https://bus.example.org/api", apiBase("https://bus.example.org/"))
        assertEquals("http://[fd7a::1]:15672/api", apiBase("fd7a::1"))
    }

    @Test
    fun workOnlyBusFile() {
        val c = Config.parse("""{"nodes":["10.0.0.1"],"user":"agents-work","pass":"p","work_key":"w","space_only":"work"}""")
        assertEquals(listOf(true), c.spaces)
        assertEquals("w", c.signingKey(true))
    }

    /** Against a broker of its own: AGENTBUS_TEST_NODE=ip, guest/guest, the `agents` topic exchange declared */
    @Test
    fun registersReceivesSendsAndLeaves() {
        val node = System.getenv("AGENTBUS_TEST_NODE")
        assumeTrue(node != null)
        val config = Config.parse("""{"nodes":["$node"],"user":"guest","pass":"guest","key":"testkey"}""")
        val a = Bus(config, "phone-a")
        val b = Bus(config, "phone-b")
        // (the test broker has no work vhost)
        assertTrue(runCatching { a.check() }.exceptionOrNull()?.message?.startsWith("work space") == true)
        a.declare(false)
        b.declare(false)
        assertEquals(listOf("panel.phone-b"), a.inboxes(false))
        assertEquals(1, a.publish(false, "panel.*", "héllo from a test"))
        val got = b.receive(false)
        assertEquals("héllo from a test", got.single().body.decodeToString())
        assertEquals("panel.phone-a", got.single().from)
        // another key: dropped
        val other = Bus(Config.parse("""{"nodes":["$node"],"user":"guest","pass":"guest","key":"wrong"}"""), "phone-c")
        other.publish(false, "panel.phone-b", "forged")
        Thread.sleep(300)
        assertTrue(b.receive(false).isEmpty())
        a.leave(false)
        b.leave(false)
        assertTrue(a.inboxes(false).none { it == "panel.phone-b" })
    }
}
