import { launch } from "./tcp.mjs";
export class MyLiteDBCluster {
  static async start(options = {}) {
    const n = options.replicas ?? 1;
    if (!Number.isInteger(n) || n < 1 || n > 32)
      throw RangeError("Expected 1 to 32 replicas");
    const aliases =
      options.aliases ??
      Array.from({ length: n + 1 }, (_, i) => {
        if (i === 0) return "mysql-master";
        if (i === 1 && options.coPrimary) return "mysql-co-master";
        const replica = i - (options.coPrimary ? 1 : 0);
        return replica === 1 ? "mysql-replica" : "mysql-replica-" + replica;
      });
    return new MyLiteDBCluster(await launch({ ...options, aliases }, n));
  }
  constructor(nodes) {
    this.nodes = nodes;
    this.primary = nodes[0];
  }
  get replicas() {
    return this.nodes.filter((n) => n !== this.primary);
  }
  resolveSource(host, port = 3306) {
    const name = host.toLowerCase();
    const node = this.nodes.find((n) =>
      n.getContainerName().toLowerCase() === name
        ? port === 3306 || n.port === port
        : (name === "localhost" || name === n.getHost()) && n.port === port,
    );
    if (!node) throw RangeError("Unknown cluster source");
    return node;
  }
  async promote(index) {
    const target = this.replicas[index];
    if (!target) throw RangeError("Invalid replica");
    await target.owner.control(target.index, "promote");
    this.primary = target;
    return target;
  }
  async reset() {
    await this.nodes[0].owner.control(0, "reset");
    await Promise.all(this.nodes.map((n) => n.clearConnections()));
    this.primary = this.nodes[0];
  }
  async resetReplications() {
    await this.nodes[0].owner.control(0, "topology");
    this.primary = this.nodes[0];
    await this.waitForReplication();
  }
  async reseed(index) {
    const target = this.replicas[index];
    if (!target) throw RangeError("Invalid replica");
    await target.owner.control(target.index, "reseed", this.primary.index);
  }
  async waitForReplication({ timeout = 5000 } = {}) {
    if (!Number.isFinite(timeout) || timeout < 0)
      throw RangeError("Invalid timeout");
    const end = Date.now() + timeout;
    const [source] = await this.primary.query("SHOW BINARY LOG STATUS");
    for (;;) {
      const statuses = await Promise.all(
        this.replicas.map(async (r) =>
          r.online ? (await r.query("SHOW REPLICA STATUS"))[0] : undefined,
        ),
      );
      for (const status of statuses)
        if (status?.Last_Errno) throw Error(status.Last_Error);
      if (
        statuses.every(
          (s) =>
            s?.Replica_SQL_Running === "Yes" &&
            s.Replica_IO_Running === "Yes" &&
            s.Exec_Source_Log_Pos >= source.Position &&
            s.Pending_Transactions === 0,
        )
      )
        return;
      if (Date.now() >= end) throw Error("Replication timeout");
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
  }
  stop() {
    return this.primary.stop();
  }
}
