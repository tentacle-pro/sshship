# `ssh_config` 完全能力指南：从入门机制到黑魔法实战

> **版本基准**：本文核心知识提取自本机 `man ssh_config`（实测环境：**OpenSSH 10.5p1 / LibreSSL 3.3.6**），并结合 OpenSSH 生产最佳实践与社区高阶玩法整理而成。
>
> 如果你以前只把 `~/.ssh/config` 当成“存服务器 IP 和别名的通讯录”，这篇文档会彻底刷新你的认知——它本质上是一套**内置规则引擎、可编程网络路由层、多路复用连接池、隧道/VPN 引擎与密码学策略中心**。

---

## 目录

- [一、核心运作机制：先懂规则，避开 90% 的坑](#一核心运作机制先懂规则避开-90-的坑)
- [二、条件引擎与模块化：`Host`、`Match`、`Tag`、`Include` 与域名规范化](#二条件引擎与模块化hostmatchtaginclude-与域名规范化)
- [三、连接提速与保活：把 SSH 变成秒开长连接池](#三连接提速与保活把-ssh-变成秒开长连接池)
- [四、跳板机与任意传输层：`ProxyJump` 与 `ProxyCommand`](#四跳板机与任意传输层proxyjump-与-proxycommand)
- [五、隧道、代理与虚拟专网：瑞士军刀级网络工具](#五隧道代理与虚拟专网瑞士军刀级网络工具)
- [六、身份认证、密钥管理与硬件安全](#六身份认证密钥管理与硬件安全)
- [七、主机校验、密码学加固与后量子时代](#七主机校验密码学加固与后量子时代)
- [八、会话交互、环境变量与本地钩子](#八会话交互环境变量与本地钩子)
- [九、生产级最佳实践：可直接抄作业的配置模板](#九生产级最佳实践可直接抄作业的配置模板)
- [十、脑洞玩法与黑魔法合集](#十脑洞玩法与黑魔法合集)
- [附录：全量指令分类速查表](#附录全量指令分类速查表)

---

## 一、核心运作机制：先懂规则，避开 90% 的坑

### 1.1 配置加载优先级

`ssh(1)` 按以下顺序读取配置，**越靠前优先级越高**：

1. **命令行参数**（如 `ssh -o User=root -p 2222 host`）
2. **用户配置文件**（`~/.ssh/config`，权限必须严格：仅属主可写，推荐 `chmod 600 ~/.ssh/config`）
3. **系统全局配置**（`/etc/ssh/ssh_config`，需全局可读）

### 1.2 最重要的铁律：首次匹配生效（First-Match Wins）

> **除非手册特别说明，每个配置项以“第一次出现的值”为准，后续重复定义会被静默忽略。**

这意味着：**越具体的规则必须写在文件越前面，通用默认规则 `Host *` 必须写在文件最末尾。**

```sshconfig
# ✅ 正确写法：先特例，后全局
Host prod-db
    User dba
    Port 2222

Host *
    User ubuntu
    Port 22
```

**多值累加的例外指令**（多次出现会按顺序追加，而非覆盖）：
- `IdentityFile`、`CertificateFile`（按顺序依次尝试）
- `LocalForward`、`RemoteForward`、`DynamicForward`（同时建立多条转发）
- `SendEnv`（追加变量名，可用 `-VAR` 清除前面设置的变量）
- `CanonicalDomains`、`Include`

### 1.3 基础语法与跨版本兼容

- **大小写**：关键字（Directive）不区分大小写（`HostName` 与 `hostname` 等价），但**参数值区分大小写**。
- **分隔符**：关键字与值之间可用空白字符或单个 `=`（`=` 周围可有空格）；在 `ssh -o Key=Val` 中用 `=` 可避免引号转义。
- **引号与注释**：含空格的参数需用双引号 `"` 包裹；`#` 开头或引号外的 `#` 之后均为注释。
- **跨版本兼容 (`IgnoreUnknown`)**：如果你的 `~/.ssh/config` 在 macOS 和旧版 Linux 服务器之间同步，某些新指令（如 macOS 专属的 `UseKeychain` 或 OpenSSH 10.x 新选项）在旧版上会报错。把 `IgnoreUnknown` 写在文件**最顶部**即可安全忽略：

```sshconfig
# 必须放在最前面，只对其后出现的未知选项生效
IgnoreUnknown UseKeychain,AddKeysToAgent,ObscureKeystrokeTiming
```

### 1.4 通配符与取反陷阱（Patterns）

模式匹配支持 `*`（零或多个任意字符）、`?`（单个任意字符）和 `!`（取反）。

- **关键特性**：在 `Host` 或逗号分隔的 pattern-list 中，**只要命中了任意一个 `!` 取反项，整个块就会被直接忽略**，哪怕前面已经命中了正向模式。
- **经典大坑**：**纯取反模式永远不会产生正向匹配！**

```sshconfig
# ❌ 错误：对 host3 来说不会匹配，因为没有任何正向匹配项
Host !host1 !host2

# ✅ 正确：必须搭配通配符 * 提供正向匹配
Host * !host1 !host2
```

### 1.5 运行时变量系统：Tokens 与环境变量

很多指令的参数支持在运行时动态展开 **Tokens**（`%` 占位符）和 **客户端环境变量**（`${ENV_VAR}`）。

| Token | 含义 | Token | 含义 |
| --- | --- | --- | --- |
| `%%` | 字面量 `%` | `%L` | 本地主机短名 |
| `%C` | `%l%h%p%r%j` 的哈希值（`ControlPath` 强烈推荐） | `%l` | 本地主机名（含域名） |
| `%d` | 本地用户 Home 目录 | `%n` | 命令行输入的原始目标主机名 |
| `%h` | 实际连接的目标主机名（经 `Hostname` 替换后） | `%p` | 目标端口 |
| `%r` | 远程登录用户名 | `%u` | 本地用户名 |
| `%i` | 本地用户 UID | `%k` | `HostKeyAlias`（未设则为原始主机名） |
| `%j` | `ProxyJump` 内容（未设为空） | `%T` | `tun`/`tap` 网卡名（未启用则为 `NONE`） |
| `%f` | 服务器主机密钥指纹（`KnownHostsCommand`/`LocalCommand`） | `%t` | 服务器主机密钥类型（如 `ssh-ed25519`） |
| `%H` | 正在查询的 known_hosts 主机名或地址 | `%K` | Base64 编码的服务器主机公钥 |
| `%I` | `KnownHostsCommand` 触发原因（`ADDRESS`/`HOSTNAME`/`ORDER`） | | |

**支持范围速览**：
- 常用 13 个 Token（`%% %C %d %h %i %j %k %L %l %n %p %r %u`）：`CertificateFile`、`ControlPath`、`IdentityAgent`、`IdentityFile`、`Include`、`KnownHostsCommand`、`LocalForward`、`Match exec`、`RemoteCommand`、`RemoteForward`、`RevokedHostKeys`、`UserKnownHostsFile`、`VersionAddendum`。
- `KnownHostsCommand` 额外支持 `%f %H %I %K %t`；`LocalCommand` 支持全部 Token。
- `Hostname` 支持 `%% %h`；`ProxyCommand` 和 `ProxyJump` 支持 `%% %h %n %p %r`。
- 环境变量 `${VAR}` 支持：`CertificateFile`、`ControlPath`、`IdentityAgent`、`IdentityFile`、`Include`、`KnownHostsCommand`、`UserKnownHostsFile`、`SetEnv`、`User`，以及 `LocalForward`/`RemoteForward` 的 Unix Socket 路径。**注意：若引用的环境变量不存在，该指令会报错并被忽略。**

> **安全警告**：OpenSSH 展开 Token 时**不会做任何 Shell 转义或过滤**。在 `ProxyCommand`、`Match exec`、`LocalCommand`、`RemoteCommand` 中使用 `%h`、`%n` 等来自命令行的 Token 时，务必合理加引号或限制主机名来源，防止命令注入。

### 1.6 调试与自省神器

改完配置不确定到底哪一条生效了？**千万别靠猜**，直接用 OpenSSH 内置的解析查看器：

```bash
# 1. 打印最终生效的完整配置（不发起网络连接）
ssh -G prod-web

# 2. 临时测试另一份配置文件
ssh -G -F /tmp/test_ssh_config prod-web

# 3. 过滤查看特定配置项
ssh -G prod-web | grep -E '^(hostname|user|port|identityfile|proxyjump|controlpath) '

# 4. 查询当前 OpenSSH 支持的所有算法（cipher / mac / kex / key / sig / HostKeyAlgorithms 等）
ssh -Q kex
ssh -Q cipher
```

---

## 二、条件引擎与模块化：`Host`、`Match`、`Tag`、`Include` 与域名规范化

### 2.1 `Match`：超越 `Host` 的完整规则引擎

`Host` 只能按命令行输入的别名做字符串匹配，而 `Match` 可以按**12 种动态条件**任意组合（且每项都支持 `!` 取反），把静态配置文件变成动态策略引擎：

| 条件关键字 | 匹配对象 | 典型用途 |
| --- | --- | --- |
| `all` | 恒为真（需单独出现或紧跟 `canonical`/`final`） | 全局兜底策略 |
| `host` | 经 `Hostname` 或规范化替换后的**真实目标主机名** | 无论别名叫什么，只要最终连到 `*.internal` 就走跳板 |
| `originalhost` | 命令行输入的原始主机名 | 区分别名与真实域名 |
| `user` | 远程目标用户名 | 连 `root` 时强制启用特定安全策略 |
| `localuser` | 本地执行 `ssh` 的用户名 | 系统级 `/etc/ssh/ssh_config` 区分用户 |
| `localnetwork` | **本地活跃网卡的 CIDR 网段** | 笔记本在公司内网直连、出门自动切跳板机 |
| `exec` | 执行本地 Shell 命令，退出码为 `0` 则为真 | 检测 VPN 是否开启、Ping 网关、检查环境变量或文件 |
| `tagged` | 匹配前文 `Tag` 指令或命令行 `ssh -P <tag>` 指定的标签 | 给主机打标签分组、或要求显式传入确认标签 |
| `command` | 远程请求的命令或子系统名（如 `"sftp"`） | 区分交互 Shell 与特定命令/SFTP |
| `sessiontype` | 会话类型：`shell` / `exec` / `subsystem` / `none` | 只在交互 `shell` 下自动启动 `tmux`，不破坏 `scp`/`rsync` |
| `version` | 本机 `ssh` 版本字符串（如 `OpenSSH_10.*`） | 跨机器同步配置时按 OpenSSH 版本启用新特性 |
| `canonical` / `final` | 触发配置文件**二次解析**，且仅在第二遍生效 | 配合 `Hostname` 重写或域名规范化后做后置规则匹配 |

> **安全提醒**：`localnetwork` 依赖本机网卡 IP（如 DHCP 分配的 `192.168.1.0/24`），在公共 Wi-Fi 环境下可能与公司网段冲突，因此**切勿仅靠 `localnetwork` 控制高危安全选项**（如关闭主机校验）。

### 2.2 `Tag`：给主机打标签做交叉分组

当你的服务器同时有多个维度（如环境 `prod`/`dev` + 云厂商 `aws`/`gcp`），光靠 `Host` 命名很难优雅复用配置。可以先用 `Tag` 贴标签，再用 `Match tagged` 统一赋权：

```sshconfig
Host api-us-1
    HostName 10.20.1.11
    Tag prod-aws

Host db-us-1
    HostName 10.20.1.50
    Tag prod-aws

Match tagged prod-aws
    User ec2-user
    ProxyJump bastion-aws
    IdentityFile ~/.ssh/id_aws_prod
```

还可以从命令行直接传标签：`ssh -P emergency api-us-1`，配合 `Match tagged emergency` 动态开启应急配置。

### 2.3 `Include`：模块化拆分与“条件引入”

配置超过 100 行就该拆分了。`Include` 支持通配符（按字典序加载）、`~`、Token 和环境变量，相对路径默认基于 `~/.ssh/`（系统配置基于 `/etc/ssh/`）：

```sshconfig
# 顶部引入个人与工作配置
Include config.d/*.conf

# 甚至支持“条件 Include”：把 Include 放在 Host 或 Match 块内部！
Match localnetwork 10.0.0.0/8
    Include work-intranet.conf
```

> **注意**：`Include` 放在某个 `Host`/`Match` 块内时，被引入文件中的顶级指令仅在满足该块条件时生效；若被引入文件内部自己又写了 `Host`/`Match`，则会按正常规则嵌套/限定作用域。

### 2.4 主机名规范化（Canonicalization）

如果你经常访问 `web01.prod.corp.example.com`，不想每次敲全名也不想写几十条 `Host` 别名，可以开启域名规范化：

```sshconfig
Host *
    CanonicalizeHostname yes         # 对非代理连接自动补全域名（设为 always 则连代理也补全）
    CanonicalDomains prod.corp.example.com staging.corp.example.com
    CanonicalizeMaxDots 1            # 主机名里最多含 1 个点才触发补全（默认 1）
    CanonicalizeFallbackLocal yes    # 补全失败时回退到系统 DNS 搜索域
    CanonicalizePermittedCNAMEs *.a.example.com:*.b.example.com
```

开启后，输入 `ssh web01` 时，OpenSSH 会自动探测 `web01.prod.corp.example.com`，解析成功后**重新扫描一遍配置文件**，触发 `Match canonical` 或 `Host *.prod.corp.example.com` 中的规则。

---

## 三、连接提速与保活：把 SSH 变成秒开长连接池

### 3.1 多路复用（Multiplexing）：零握手秒连

每次 `ssh`、`scp`、`rsync`、`git push` 都要走 TCP 三次握手 + SSH 密钥交换 + 身份认证，跨国或走跳板机时动辄耗时 1~3 秒。开启多路复用后，后续所有会话**复用同一条已加密的 TCP 连接**，延迟降到毫秒级：

```sshconfig
Host *
    ControlMaster auto
    # 使用 %C（哈希值）避免主机名过长触发 Unix Socket 104/108 字节路径上限
    ControlPath ~/.ssh/sockets/cm-%C
    # 最后一个会话关闭后，主连接仍在后台保持 10 分钟（可设为 yes 永久保持）
    ControlPersist 10m
```

> **提示**：请先执行 `mkdir -p ~/.ssh/sockets && chmod 700 ~/.ssh/sockets`。

管理后台主连接的常用控制命令（`ssh -O`）：

```bash
ssh -O check prod-web     # 检查复用连接是否存活及 PID
ssh -O exit prod-web      # 立刻关闭后台主连接
ssh -O stop prod-web      # 不再接收新连接，等现有会话结束自动退出
ssh -O forward -L 8080:127.0.0.1:80 prod-web  # 在已有连接上热添加端口转发！
ssh -O cancel  -L 8080:127.0.0.1:80 prod-web  # 热取消端口转发！
```

### 3.2 断线保活与防“假死”

路由器/NAT 网关或云防火墙常常会静默丢弃长时间无流量的 TCP 会话，导致终端卡死。

| 指令 | 作用层 | 特点与推荐设置 |
| --- | --- | --- |
| `ServerAliveInterval 30` | SSH 加密信道层 | 每 30 秒无数据时发一次加密心跳，**不可被中间人伪造** |
| `ServerAliveCountMax 3` | SSH 加密信道层 | 连续 3 次（共约 90 秒）无响应则主动断开，避免终端永久假死 |
| `TCPKeepAlive yes` | 内核 TCP 层 | 默认开启；若网络偶发抖动导致频繁断线，可设为 `no` 仅依赖 `ServerAliveInterval` |

### 3.3 超时、重试与精细通道回收

- `ConnectTimeout 10`：限制 TCP 建连 + SSH 握手总超时（秒），避免连不通的机器卡住几分钟。
- `ConnectionAttempts 3`：建连失败时每秒重试 1 次（共 3 次），非常适合脚本和刚重启的云主机。
- **`ChannelTimeout`**（OpenSSH 9.2+ 宝藏特性）：按通道类型自动关闭长时间无流量的闲置通道，支持 `session`、`agent-connection`、`direct-tcpip`、`forwarded-tcpip`、`x11-connection`、`tun-connection` 以及聚合的 `global`：

```sshconfig
Host prod-*
    # 交互会话闲置 30 分钟自动关闭，Agent 转发通道闲置 5 分钟关闭
    ChannelTimeout session=30m agent-connection=5m
```

### 3.4 网络层调优

- `AddressFamily inet`：强制只走 IPv4（`inet6` 仅 IPv6，`any` 默认），遇到 IPv6 路由黑洞卡顿 30 秒时立竿见影。
- `BindAddress` / `BindInterface`：多网卡/多出口机器指定源 IP 或源网卡发出 SSH 连接。
- `IPQoS`：设置 DSCP 流量优先级，默认交互会话为 `ef`（加速转发，打字跟手），非交互会话为 `none`（默认，不抢带宽）。
- `Compression`：是否启用压缩（默认 `no`）。仅在极低带宽纯文本链路有意义；**官方明确警告**：若同一连接上同时混跑受信任流量与不受信任流量（如开放端口转发），开启压缩会引入类似 CRIME 的信息泄露侧信道风险。

---

## 四、跳板机与任意传输层：`ProxyJump` 与 `ProxyCommand`

### 4.1 `ProxyJump`：现代多级跳板标准姿势

过去大家在跳板机上用 `ForwardAgent` 甚至把私钥拷到跳板机上，既危险又繁琐。`ProxyJump`（命令行 `-J`）会让本机先连跳板机，再由跳板机建立一条端到端加密的 TCP 隧道直通目标机——**私钥全程留在本地，跳板机完全看不到明文流量！**

```sshconfig
Host bastion
    HostName jump.example.com
    User ops

Host inner-app
    HostName 10.0.10.25
    User deploy
    ProxyJump bastion

# 支持逗号串联多级跳板，按顺序依次穿透
Host deep-db
    HostName 172.16.99.8
    ProxyJump bastion1,ops@bastion2:2222
```

- 设为 `ProxyJump none` 可取消前面或全局设置的跳板。
- **注意**：目标主机的其他配置（如 `User`、`IdentityFile`）**不会**自动应用到跳板机上，跳板机需要写自己的 `Host` 块。

### 4.2 `ProxyCommand`：万物皆可走 SSH

`ProxyCommand` 是 SSH 最强大的扩展口：只要一个命令能把自己的 `stdin`/`stdout` 最终接到某台机器的 `sshd`（或 `sshd -i`）上，SSH 就能在它上面跑完整协议。

```sshconfig
# 1. 通过 HTTP CONNECT 代理连接外部 SSH
Host via-http-proxy
    HostName git.example.com
    ProxyCommand /usr/bin/nc -X connect -x 192.0.2.10:8080 %h %p

# 2. 通过本地 SOCKS5 代理连接
Host via-socks
    HostName target.example.com
    ProxyCommand /usr/bin/nc -X 5 -x 127.0.0.1:1080 %h %p

# 3. 通过 AWS Systems Manager (SSM) 连接无公网 IP 的 EC2
Host i-* mi-*
    ProxyCommand sh -c "aws ssm start-session --target %h --document-name AWS-StartSSHSession --parameters 'portNumber=%p'"
```

- **互斥规则**：`ProxyJump` 和 `ProxyCommand` 相互竞争，**先出现的生效**，后出现的被忽略。
- `ProxyUseFdpass yes`：允许 `ProxyCommand` 把建好连接的 File Descriptor 直接传回 `ssh` 进程后自身退出，减少常驻进程开销。
- `NoHostAuthenticationForProxyCommand yes`：仅在使用自定义 `ProxyCommand` 且底层已提供强认证时禁用主机校验（默认 `no`，谨慎使用）。

---

## 五、隧道、代理与虚拟专网：瑞士军刀级网络工具

SSH 内置了完整的四层端口转发、SOCKS 代理、Unix Socket 转发，甚至三层/二层 VPN 隧道！而且全部可以写进 `ssh_config`，告别超长命令行。

### 5.1 三大经典转发对比

| 指令 | 等价参数 | 流量方向 | 典型场景 |
| --- | --- | --- | --- |
| `LocalForward [bind:]port dest:port` | `-L` | **本地 → 远程** | 访问内网数据库、Redis、K8s Dashboard、管理后台 |
| `RemoteForward [bind:]port dest:port` | `-R` | **远程 → 本地** | 把本地开发机暴露给公网/远程测试（内网穿透/Webhook 调试） |
| `DynamicForward [bind:]port` | `-D` | **本地 SOCKS4/5 → 远程出口** | 浏览器/终端通过远程服务器访问内网所有 Web 服务 |

### 5.2 鲜为人知的隐藏神技

1. **Unix Domain Socket 转发**：只要 `LocalForward` 或 `RemoteForward` 的任意一端包含 `/`，OpenSSH 就会自动把它识别为 Unix Socket！你可以直接把远程服务器的 `/var/run/docker.sock`、MySQL Socket 或 Redis Socket 映射到本地文件：
   ```sshconfig
   Host remote-docker
       HostName 10.0.1.20
       LocalForward /tmp/remote-docker.sock /var/run/docker.sock
       StreamLocalBindUnlink yes    # 自动清理残留旧 socket 文件
       StreamLocalBindMask 0177     # 仅属主可读写（默认）
   ```
   然后本地执行 `DOCKER_HOST=unix:///tmp/remote-docker.sock docker ps` 即可无缝操作远程 Docker！

2. **反向 SOCKS5 代理（`RemoteForward` 省略目标地址）**：
   如果只写监听端口、不写第二参数，远程机器上就会多出一个**反向 SOCKS4/5 代理**，让没有外网权限的隔离服务器借用你本地电脑的网络！配合 `PermitRemoteOpen` 可以严格限制它能访问的目标白名单：
   ```sshconfig
   Host airgapped-server
       HostName 10.99.0.5
       RemoteForward 127.0.0.1:10808
       PermitRemoteOpen pypi.org:443 files.pythonhosted.org:443
   ```

3. **动态分配远程端口**：`RemoteForward 0 127.0.0.1:3000` 会让远程 `sshd` 自动分配一个空闲端口并打印出来。

4. **转发辅助控制指令**：
   - `GatewayPorts yes`：允许局域网其他机器连接你本地监听的转发端口（默认 `no`，仅监听 `127.0.0.1`）。
   - `ExitOnForwardFailure yes`：端口被占用或转发失败时立刻退出，而不是静默成功（脚本与后台隧道**强烈建议开启**）。
   - `ClearAllForwardings yes`：清空配置中所有转发规则（`scp`/`sftp` 会自动开启此项，避免端口冲突）。
   - `SessionType none`（等价 `-N`）+ `ForkAfterAuthentication yes`（等价 `-f`）：认证完成后自动退到后台，专门用来跑纯隧道！

### 5.3 原生 Layer 2 / Layer 3 VPN（`Tunnel` & `TunnelDevice`）

OpenSSH 甚至能直接拉起虚拟网卡（`tun` 三层点对点 / `tap` 二层以太网），充当轻量级 VPN（需两端 root 权限及服务端 `PermitTunnel yes`）：

```sshconfig
Host vpn-gateway
    HostName vpn.example.com
    User root
    Tunnel point-to-point    # 可选 yes / point-to-point (L3) / ethernet (L2) / no
    TunnelDevice 0:0         # local_tun:remote_tun，默认 any:any
```

---

## 六、身份认证、密钥管理与硬件安全

### 6.1 精准投递密钥，终结 `Too many authentication failures`

如果你在 `ssh-agent` 里加了 10 把密钥，连一台限制 `MaxAuthTries 6` 的服务器时，SSH 会把 Agent 里的密钥挨个试一遍，还没轮到对的那把就被踢出来了。

**标准解法**：`IdentityFile` + `IdentitiesOnly yes`

```sshconfig
Host github.com
    User git
    IdentityFile ~/.ssh/id_ed25519_github
    IdentitiesOnly yes
```

- **高阶技巧**：`IdentityFile` **可以直接指向 `.pub` 公钥文件**！当私钥托管在 1Password、YubiKey、Secretive 或远程 Agent 中、本地磁盘压根没有私钥文件时，指定 `IdentityFile ~/.ssh/work.pub` + `IdentitiesOnly yes` 依然能精准告诉 SSH 从 Agent 里挑出对应的那把私钥。
- 设为 `IdentityFile none` 表示不加载任何默认密钥文件。

### 6.2 SSH CA 证书认证（`CertificateFile`）

在大规模团队中，分发 `authorized_keys` 难以管理且无法过期。OpenSSH 原生支持 CA 签发的短生命周期用户证书（如有效期 8 小时）：
- 如果证书命名为 `<IdentityFile>-cert.pub`（例如 `id_ed25519-cert.pub`），SSH 会自动发现并加载；
- 否则可通过 `CertificateFile` 显式指定多个证书文件（支持多值累加）。

### 6.3 Agent 管理与 macOS 专属集成

| 指令 | 能力与用法 |
| --- | --- |
| `IdentityAgent` | 覆盖 `SSH_AUTH_SOCK`，为不同主机指定不同的 Agent Socket（如 1Password、Secretive、GPG Agent），设为 `none` 则禁用 Agent |
| `AddKeysToAgent` | 首次解锁密钥后自动加入 Agent。支持 `no`、`yes`、`ask`、`confirm`（每次使用弹窗确认），甚至**直接填超时时间**如 `4h` 或 `confirm 1h`（到期自动从 Agent 清除！） |
| `UseKeychain yes` | **macOS 专属**：自动从系统钥匙串读取/保存密钥口令（与 `PKCS11Provider` 互斥） |
| `ForwardAgent` | 将本地 Agent 转发给远端。除 `yes`/`no` 外，**还可以指定一个独立的受限 Agent Socket 路径**（如 `ForwardAgent ~/.ssh/restricted-agent.sock`），避免把所有私钥暴露给跳板机 |

> **安全铁律**：尽量用 `ProxyJump` 替代 `ForwardAgent yes`。如果远端服务器上有 root 权限的攻击者，他虽然偷不走你的私钥文件，但可以直接通过转发过去的 Unix Socket 借用你的密钥登录你名下的其他服务器。

### 6.4 硬件安全密钥与认证策略

- **FIDO2 / YubiKey / Touch ID (`SecurityKeyProvider`)**：默认支持内置 USB HID 的 `ed25519-sk` / `ecdsa-sk` 硬件密钥，也可指向第三方库（如支持 macOS Secure Enclave 的驱动，或 `$SSH_SK_PROVIDER` 环境变量）。
- **智能卡 / HSM (`PKCS11Provider`)**：指定 PKCS#11 动态库路径（如 OpenSC / YubiKey PIV）。
- **防 Agent 劫持扩展 (`PubkeyAuthentication host-bound`)**：OpenSSH 8.9+ 引入的 `host-bound` 认证扩展，把签名与目标服务器主机公钥绑定，配合 `ssh-add -h` 可实现按主机受限的 Agent 转发。
- **认证顺序与非交互模式**：
  - `PreferredAuthentications`：自定义认证尝试顺序（默认 `gssapi-with-mic,hostbased,publickey,keyboard-interactive,password`）。如果某台服务器不支持 GSSAPI 导致登录卡顿几秒，关闭 `GSSAPIAuthentication no` 即可秒连。
  - `BatchMode yes`：脚本/CI 专用，彻底禁用所有密码与交互确认提示，需要交互时直接报错退出，防止脚本永久挂起。
  - 其他：`PasswordAuthentication`、`KbdInteractiveAuthentication`、`KbdInteractiveDevices`、`NumberOfPasswordPrompts`（默认 3）、`HostbasedAuthentication`、`EnableSSHKeysign`、`GSSAPIDelegateCredentials`。

---

## 七、主机校验、密码学加固与后量子时代

### 7.1 主机公钥校验与 `known_hosts` 进阶

| 指令 | 推荐值 / 用途 |
| --- | --- |
| `StrictHostKeyChecking` | **`accept-new`**（强烈推荐！首次连接自动记录，但一旦主机密钥变更立即拦截防 MITM）；另有 `ask`（默认）、`yes`（最严）、`no`/`off`（危险，仅限临时销毁的测试机） |
| `HostKeyAlias` | 为目标指定独立的 `known_hosts` 查找别名。**神技**：当你通过不同本地端口转发连接多个内网容器（都是 `127.0.0.1`）时，给每个 `Host` 配不同的 `HostKeyAlias`，彻底告别主机密钥冲突！ |
| `UserKnownHostsFile` | 可按项目/环境隔离多个文件，设为 `none` 忽略用户库；`GlobalKnownHostsFile` 对应系统级 `/etc/ssh/ssh_known_hosts` |
| `HashKnownHosts yes` | 对新写入 `known_hosts` 的主机名/IP 做哈希，防止本机文件泄露暴露你的资产拓扑 |
| `UpdateHostKeys yes` | 默认自动启用，服务端轮换新主机密钥时优雅无感更新（设为 `ask` 时与 `ControlPersist` 不兼容） |
| `CheckHostIP` | 默认 `no`；设为 `yes` 会额外校验 IP，在云环境弹性 IP 场景下容易误报 |
| `NoHostAuthenticationForLocalhost` | 仅对 `localhost` 跳过主机校验（适合本地频繁重建的虚拟机/容器映射） |
| `RevokedHostKeys` | 指定已吊销的服务器公钥列表或 OpenSSH KRL 文件（注意：若配置了该项但文件不可读，将**拒绝所有连接**） |
| `VerifyHostKeyDNS` | 通过 DNSSEC + `SSHFP` 记录验证主机指纹（`yes` / `ask` / `no`） |
| **`KnownHostsCommand`** | **动态主机密钥源**：每次连接调用自定义脚本（支持 `%h %H %f %K %t %I`）实时从 AWS/GCP/Vault/内部 CMDB 输出合法的主机公钥！ |

### 7.2 OpenSSH 10.x 的密码学默认基线与后量子保护

在 OpenSSH 10.5p1 中，**后量子混合密钥交换已经成为默认第一优先级**，用于防御“先窃听存储、未来用量子计算机解密（Harvest Now, Decrypt Later）”攻击：

- **`KexAlgorithms`**（密钥交换）：默认首选 `mlkem768x25519-sha256`（NIST 标准化 ML-KEM-768 + X25519 混合后量子算法）和 `sntrup761x25519-sha512`。
- **`Ciphers`**（对称加密）：默认首选 `chacha20-poly1305@openssh.com`，其次 `aes128-gcm` / `aes256-gcm` / `aes*-ctr`。
- **`MACs`**（消息认证码）：优先采用 `-etm`（Encrypt-then-MAC，先加密后认证）算法。
- **签名算法家族**：`HostKeyAlgorithms`、`PubkeyAcceptedAlgorithms`、`CASignatureAlgorithms`、`HostbasedAcceptedAlgorithms`（已内置混合后量子签名 `ssh-mldsa44-ed25519@openssh.com`）。
- **增删置顶操作符**（连旧设备必会语法！）：
  - `+algo`：在默认列表**末尾追加**（保留现代默认安全基线，同时兼容老旧设备）
  - `-algo`：从默认列表**移除**（支持通配符，如 `-*sha1*`）
  - `^algo`：把指定算法**置顶**到默认列表最前面
- **`RequiredRSASize 2048`**：提高允许的最小 RSA 密钥长度（默认 1024，只可调高不可调低）。
- **`RekeyLimit 1G 1h`**：传输满 1GB 或连接满 1 小时自动重新协商会话密钥。
- **`WarnWeakCrypto`**：默认 `yes`，协商到弱算法或非后量子 KEX 时打印警告；可设为 `no-pq-kex` 仅静默非后量子提醒，或 `no` 关闭全部警告。

### 7.3 反侧信道与防御性黑科技

- **`ObscureKeystrokeTiming`**（默认 `yes`，20ms 间隔）：对抗被动网络流量分析的“击键时间指纹攻击”（攻击者可通过观察你敲密码时每个加密包的时间间隔反推按键）。OpenSSH 会把交互按键对齐到固定时间片发送，并在停止输入后继续发一阵伪造的“假按键包”。可自定义为 `interval:80`（80ms）或 `no`。
- **`VisualHostKey yes`**：登录时打印服务器公钥指纹的 Randomart ASCII 艺术图，人眼对图案变化比对 64 位十六进制字符串敏感得多。
- **`FingerprintHash sha256`**（默认，可选 `md5`）：控制指纹哈希算法。
- **`RefuseConnection`**（OpenSSH 10.x 新利器！）：直接在 `ssh_config` 层面**拦截连接并打印自定义错误信息、返回非零退出码**。非常适合用来做“高危机器防误操作提醒”或“已下线机器迁移提示”：

```sshconfig
Host old-prod-db
    RefuseConnection "该数据库已迁移至 prod-db-v2，请勿再连接旧节点！"
```

---

## 八、会话交互、环境变量与本地钩子

### 8.1 终端、远程命令与交互转义

- **`RequestTTY`**：控制是否分配伪终端（`auto` / `yes` / `force` / `no`，对应 `-t` / `-T`）。搭配 `RemoteCommand` 启动交互程序（如 `tmux`、`htop`）时需设为 `yes`。
- **`RemoteCommand`**：连上后自动在远端执行的命令（支持 Token）。例如连上即自动切目录或 attach `tmux`。
- **`SessionType`**：设为 `none`（同 `-N`）只建隧道不启 Shell；`subsystem`（同 `-s`）调用子系统；`default` 为正常模式。
- **`StdinNull yes`**（同 `-n`）：把标准输入重定向自 `/dev/null`，后台运行或 `while read` 循环里批量 `ssh` 时防止吞掉外层输入流。
- **`EscapeChar`**（默认 `~`）：控制会话内转义前缀（回车后按 `~.` 强杀卡死连接、`~?` 查看帮助、`~^Z` 挂起 SSH）。传输纯二进制流时设为 `none`。
- **`EnableEscapeCommandline yes`**：开启 `~C` 交互命令行（默认关闭）。开启后，在**已建立的 SSH 会话中**按回车再输入 `~C`，会弹出 `ssh>` 提示符，可以现场动态输入 `-L 8080:localhost:80` 或 `-KL 8080` 增删端口转发，无需断开重连！

### 8.2 环境变量透传

- **`SendEnv`**：把本地已有的环境变量传给远端（支持通配符，如 `SendEnv LANG LC_* COLORTERM`；用 `-VAR` 撤销前文配置）。
- **`SetEnv`**：直接定义 `NAME=VALUE` 传给远端，**支持 Token 和本地 `${ENV}` 展开**（如 `SetEnv TERM=xterm-256color`，解决 Ghostty 等现代终端连旧服务器报 `unknown terminal type` 的经典问题！）。

> **提示**：除 `TERM` 外，其他环境变量都需要服务端 `/etc/ssh/sshd_config` 中配置对应的 `AcceptEnv` 才会接收。

### 8.3 本地钩子（`PermitLocalCommand` + `LocalCommand`）

连接建立成功后，在**本机**同步执行一条命令（支持全部 Token，如 `%n %h %r %p %f`）：

```sshconfig
Host prod-*
    PermitLocalCommand yes
    # 例如记录本地审计日志、发送系统通知或切换终端外观
    LocalCommand echo "[$(date '+%F %T')] connected %r@%n (%h:%p)" >> ~/.ssh/audit.log
```

### 8.4 X11 图形转发与精细日志

- **X11 转发**：`ForwardX11`、`ForwardX11Trusted`（默认 `no`，不信任模式 20 分钟后自动失效防窃听键盘）、`ForwardX11Timeout`、`XAuthLocation`。
- **日志与源码级调试**：
  - `LogLevel`：`QUIET` / `FATAL` / `ERROR` / `INFO`（默认）/ `VERBOSE` / `DEBUG`（`DEBUG1`）/ `DEBUG2` / `DEBUG3`。
  - **`LogVerbose`**：精准开启 OpenSSH 源码中特定文件、函数或行号的详细日志！例如 `kex.c:*:1000,*:kex_exchange_identification():*,packet.c:*`。
  - `SyslogFacility`：指定 syslog 设施（默认 `USER`）。
  - `VersionAddendum`：在客户端 SSH 协议 Banner 后附加自定义文本（支持 Token）。

---

## 九、生产级最佳实践：可直接抄作业的配置模板

### 9.1 推荐目录结构

```text
~/.ssh/
├── config                 # 主入口：少量全局开关 + Include + 底部 Host * 默认基线
├── config.d/
│   ├── 10-work.conf       # 公司业务主机与跳板
│   ├── 20-personal.conf   # 个人 VPS / HomeLab
│   ├── 30-git.conf        # GitHub / GitLab 多账号隔离
│   └── 90-legacy.conf     # 老旧设备隔离舱
├── sockets/               # 权限 700，专门存放 ControlPath 复用 socket
└── keys/                  # 权限 700，按用途命名的密钥文件
```

### 9.2 黄金主配置文件（`~/.ssh/config`）

```sshconfig
# ============================================================
# 0. 跨版本兼容（必须置顶）
# ============================================================
IgnoreUnknown UseKeychain,AddKeysToAgent,ObscureKeystrokeTiming,ChannelTimeout,WarnWeakCrypto

# ============================================================
# 1. 模块化引入（按文件名顺序加载，具体规则优先）
# ============================================================
Include config.d/*.conf

# ============================================================
# 2. 全局默认基线（必须置底：First-Match Wins）
# ============================================================
Host *
    # --- 性能与多路复用 ---
    ControlMaster auto
    ControlPath ~/.ssh/sockets/cm-%C
    ControlPersist 10m
    ConnectTimeout 10

    # --- 断线检测与保活 ---
    ServerAliveInterval 30
    ServerAliveCountMax 3
    TCPKeepAlive yes

    # --- 身份与密钥管理 ---
    IdentitiesOnly yes
    AddKeysToAgent 4h
    UseKeychain yes
    GSSAPIAuthentication no

    # --- 安全基线 ---
    StrictHostKeyChecking accept-new
    HashKnownHosts yes
    UpdateHostKeys yes
    ForwardAgent no
    ForwardX11 no
    RequiredRSASize 2048
    VisualHostKey no
```

### 9.3 高频痛点排障速查

| 痛点 | 根因 | 一行解法 |
| --- | --- | --- |
| `Too many authentication failures` | Agent 密钥过多撞上服务端重试上限 | 配 `IdentityFile ~/.ssh/xx` + `IdentitiesOnly yes` |
| Ghostty 等新终端连老机器报 `xterm-ghostty: unknown terminal type` | 远端缺少 terminfo | `SetEnv TERM=xterm-256color` |
| 敲 `ssh` 卡 5~10 秒才出提示 | GSSAPI 尝试或 IPv6 路由超时 | `GSSAPIAuthentication no` + `AddressFamily inet` |
| 同一 IP 不同端口/容器报主机密钥冲突 | `known_hosts` 按 IP 冲突 | 给每个 `Host` 配唯一的 `HostKeyAlias` |
| `ControlPath` 报错路径太长 | Unix Socket 路径限 104/108 字节 | 用 `ControlPath ~/.ssh/sockets/cm-%C` |

---

## 十、脑洞玩法与黑魔法合集

以下玩法全部基于 `man ssh_config` 原生能力，**零第三方守护进程**即可实现：

### 玩法 1：漫游笔记本自动切换“公司直连 / 外网走跳板”

同一条 `ssh app-prod`，在公司内网直连毫秒级延迟，带着电脑去咖啡馆自动走跳板机：

```sshconfig
# 先定义目标主机的基础信息
Host app-prod
    HostName 10.20.30.40
    User deploy

# 如果本机网卡不在公司内网段，则自动挂上跳板机
Match host 10.20.30.* !localnetwork 10.0.0.0/8
    ProxyJump bastion.example.com
```

如果公司靠 VPN 或特定网关判断，把 `!localnetwork` 换成 `exec` 更精准：

```sshconfig
# 仅在探测不到内网网关时自动启用跳板
Match host 10.20.30.* !exec "nc -z -w 1 10.20.30.1 22 2>/dev/null"
    ProxyJump bastion.example.com
```

### 玩法 2：高危生产环境的“双保险防手抖护栏”

利用 OpenSSH 10.x 的 `RefuseConnection` + `Match !tagged`，默认禁止直接敲 `ssh prod-db` 登录生产库，必须显式带上安全确认标签 `ssh -P prod-confirm prod-db` 才放行！

```sshconfig
Host prod-db
    HostName 10.88.0.10
    User dba

# 没带 -P prod-confirm 标签就直接拦截！
Match originalhost prod-db !tagged prod-confirm
    RefuseConnection "⚠️ 生产数据库受保护！确认操作请使用：ssh -P prod-confirm prod-db"
```

### 玩法 3：登录即自动恢复 `tmux`，且完全不破坏 `scp` / `rsync`

以前配 `RemoteCommand tmux new -As main` 最大的坑是会把 `scp`、`sftp`、`rsync` 和 `ssh host "ls"` 全搞挂。用 `Match sessiontype shell` 精准限定**只在交互 Shell 会话生效**：

```sshconfig
Host dev-box
    HostName 192.168.10.50
    User dev

Match originalhost dev-box sessiontype shell
    RequestTTY yes
    RemoteCommand tmux new-session -A -s main
```

### 玩法 4：一条 `ssh dev-tunnels` 后台拉起整套微服务 + 远程 Docker 隧道

把一堆本地端口转发、Unix Socket 转发打包成一个虚拟 `Host`，认证完自动退到后台，失败自动报错：

```sshconfig
Host dev-tunnels
    HostName dev.internal.example.com
    User dev
    SessionType none                 # 等价 -N，不启动远程 Shell
    ForkAfterAuthentication yes      # 等价 -f，认证后自动后台运行
    ExitOnForwardFailure yes         # 任意端口占用立即报错退出
    LocalForward 15432 127.0.0.1:5432
    LocalForward 16379 127.0.0.1:6379
    LocalForward /tmp/dev-docker.sock /var/run/docker.sock
    StreamLocalBindUnlink yes
```

以后每天上班只需敲 `ssh dev-tunnels`，关掉只需要 `ssh -O exit dev-tunnels`。

### 玩法 5：给“断网隔离服务器”临时借用本机网络装包

内网隔离机连不上公网下载依赖？用无目标参数的 `RemoteForward` 开一条反向 SOCKS5 代理，并用 `PermitRemoteOpen` 锁死只允许访问包仓库域名：

```sshconfig
Host isolated-node
    HostName 10.99.1.12
    User ops
    RemoteForward 127.0.0.1:10808
    PermitRemoteOpen pypi.org:443 files.pythonhosted.org:443 registry.npmjs.org:443
```

登录远端后即可临时使用：`ALL_PROXY=socks5h://127.0.0.1:10808 pip install requests`。

### 玩法 6：用 `ProxyCommand` 统一收纳 Cloudflare Tunnel / K8s / 云厂商无公网机器

任何能提供标准输入输出字节流的连接工具，都可以伪装成标准 SSH 主机，从而自动享有 `scp`、`rsync`、VS Code Remote-SSH 和 TUI 工具支持：

```sshconfig
# Cloudflare Access Tunnel
Host *.cf.example.com
    ProxyCommand /opt/homebrew/bin/cloudflared access ssh --hostname %h
```

### 玩法 7：动态主机密钥零维护（`KnownHostsCommand`）

云上弹性机器天天销毁重建，每次都要手动删 `~/.ssh/known_hosts` 很烦，关掉 `StrictHostKeyChecking` 又不安全。用 `KnownHostsCommand` 动态向权威数据源（如内部 API、Vault、AWS EC2 Console Output）查询公钥：

```sshconfig
Host *.cloud.internal
    UserKnownHostsFile none
    KnownHostsCommand /usr/local/bin/fetch-hostkey --host %h --reason %I
```

只要脚本按标准 `known_hosts` 格式输出公钥到 stdout，OpenSSH 就会像信任本地文件一样做严格密码学验证。

### 玩法 8：多 Git 身份 + 多密钥代理（1Password / YubiKey / 本地私钥）隔离

工作仓库走公司 1Password Agent，个人开源仓库走本地 Ed25519 私钥，互不干扰：

```sshconfig
Host github-work
    HostName github.com
    User git
    IdentityAgent "~/Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock"
    IdentityFile ~/.ssh/work_github.pub
    IdentitiesOnly yes

Host github-personal
    HostName github.com
    User git
    IdentityAgent none
    IdentityFile ~/.ssh/id_ed25519_personal
    IdentitiesOnly yes
```

### 玩法 9：给老旧交换机/古董服务器建“安全隔离舱”

不要为了连一台 10 年前的路由器去放宽全局 `Host *` 的密码学算法！用 `+` 仅对单台设备做最小化兼容：

```sshconfig
Host legacy-switch-01
    HostName 192.168.100.1
    User admin
    KexAlgorithms +diffie-hellman-group14-sha1
    HostKeyAlgorithms +ssh-rsa
    PubkeyAcceptedAlgorithms +ssh-rsa
    Ciphers +aes128-cbc
    WarnWeakCrypto no-pq-kex
```

### 玩法 10：不重连“热插拔”端口转发（`~C`）

连上服务器查了半天日志，突然想把远端 `localhost:9090` 的 Prometheus 面板映射到本地看一眼，但又不想断掉当前终端？

```sshconfig
Host dev-*
    EnableEscapeCommandline yes
```

在已有终端里按一次 `<Enter>`，再快速输入 `~C`，界面就会切出 `ssh>` 交互命令行：

```text
ssh> -L 9090:127.0.0.1:9090
Forwarding port.
```

用完再来一次 `<Enter>~C` 输入 `-KL 9090` 即可当场卸载！

---

## 附录：全量指令分类速查表

覆盖本机 `man ssh_config`（OpenSSH 10.5p1）全部配置关键字，便于速查与后续蒸馏：

### 1. 结构、匹配与主机解析
| 指令 | 说明 |
| --- | --- |
| `Host` | 按模式匹配命令行主机名开启配置块 |
| `Match` | 按多维条件（`exec`/`localnetwork`/`tagged`/`sessiontype` 等）开启配置块 |
| `Include` | 引入外部配置文件（支持通配符、Token、环境变量及条件引入） |
| `Tag` | 为当前连接打标签，供 `Match tagged` 使用 |
| `Hostname` | 真实目标主机名或 IP（支持 `%%`、`%h`） |
| `Port` | 目标端口（默认 `22`） |
| `User` | 远程登录用户名（支持 Token 和环境变量） |
| `IgnoreUnknown` | 忽略其后出现的未知配置关键字 |
| `CanonicalizeHostname` | 是否规范化主机名（`no`/`yes`/`always`/`none`） |
| `CanonicalDomains` | 主机名规范化搜索的域名后缀列表 |
| `CanonicalizeMaxDots` | 触发规范化的最大点号数（默认 `1`） |
| `CanonicalizeFallbackLocal` | 规范化失败是否回退系统解析器（默认 `yes`） |
| `CanonicalizePermittedCNAMEs` | 允许在规范化期间跟踪的 CNAME 规则 |

### 2. 多路复用、连接控制与网络层
| 指令 | 说明 |
| --- | --- |
| `ControlMaster` | 多路复用模式（`no`/`yes`/`ask`/`auto`/`autoask`） |
| `ControlPath` | 多路复用控制 Socket 路径（推荐含 `%C`） |
| `ControlPersist` | 主连接后台驻留时间（`no`/`yes`/`0`/时间间隔） |
| `ServerAliveInterval` | SSH 层加密心跳发送间隔（秒，默认 `0` 关闭） |
| `ServerAliveCountMax` | 心跳无响应最大次数（默认 `3`） |
| `TCPKeepAlive` | 是否启用内核 TCP Keepalive（默认 `yes`） |
| `ConnectTimeout` | 建连与握手总超时（秒） |
| `ConnectionAttempts` | 建连重试次数（默认 `1`） |
| `ChannelTimeout` | 按通道类型设置闲置自动关闭超时 |
| `AddressFamily` | 地址族（`any`/`inet`/`inet6`） |
| `BindAddress` | 指定本地源 IP 地址 |
| `BindInterface` | 指定本地源网络接口 |
| `IPQoS` | 设置交互/非交互流量的 DSCP 优先级 |
| `Compression` | 是否开启流压缩（默认 `no`） |

### 3. 跳板、代理、转发与隧道
| 指令 | 说明 |
| --- | --- |
| `ProxyJump` | 单跳或多跳 SSH 跳板主机（逗号分隔，或 `none`） |
| `ProxyCommand` | 自定义连接命令，通过 stdin/stdout 承载 SSH 流量 |
| `ProxyUseFdpass` | 允许 `ProxyCommand` 传递已连接 FD 后退出 |
| `LocalForward` | 本地端口或 Unix Socket 正向转发 |
| `RemoteForward` | 远程端口/Unix Socket 反向转发（省略目标即反向 SOCKS 代理） |
| `DynamicForward` | 本地 SOCKS4/SOCKS5 动态代理端口 |
| `PermitRemoteOpen` | 限制反向 SOCKS 代理允许访问的目标白名单 |
| `GatewayPorts` | 本地转发端口是否允许外部主机访问（默认 `no`） |
| `ExitOnForwardFailure` | 端口转发失败时是否立即终止连接（默认 `no`） |
| `ClearAllForwardings` | 清空此前及命令行指定的所有端口转发 |
| `StreamLocalBindMask` | 转发创建 Unix Socket 的 umask（默认 `0177`） |
| `StreamLocalBindUnlink` | 创建前是否自动删除已存在的 Unix Socket 文件 |
| `Tunnel` | 请求 `tun`/`tap` 虚拟网卡转发（`point-to-point`/`ethernet`） |
| `TunnelDevice` | 指定本地与远程隧道设备号（默认 `any:any`） |

### 4. 身份认证、密钥与硬件安全
| 指令 | 说明 |
| --- | --- |
| `IdentityFile` | 指定私钥（或用于匹配 Agent 的公钥）路径，支持多值累加 |
| `IdentitiesOnly` | 仅使用显式配置的密钥，不盲目尝试 Agent 中其他密钥 |
| `CertificateFile` | 指定用户 SSH CA 证书文件，支持多值累加 |
| `IdentityAgent` | 指定认证代理 Socket 路径、环境变量或 `none` |
| `AddKeysToAgent` | 解锁私钥后自动加入 Agent（支持 `confirm`/`ask`/有效期） |
| `ForwardAgent` | 是否转发本地 Agent（支持指定受限 Socket 路径） |
| `UseKeychain` | macOS 专属：使用系统钥匙串存取密钥口令 |
| `SecurityKeyProvider` | 指定 FIDO2/安全密钥驱动库路径 |
| `PKCS11Provider` | 指定 PKCS#11 智能卡/HSM 共享库路径 |
| `PreferredAuthentications` | 客户端尝试认证方法的优先级顺序 |
| `PubkeyAuthentication` | 是否启用公钥认证（`yes`/`no`/`unbound`/`host-bound`） |
| `PasswordAuthentication` | 是否启用密码认证（默认 `yes`） |
| `KbdInteractiveAuthentication` | 是否启用键盘交互认证（默认 `yes`） |
| `KbdInteractiveDevices` | 指定键盘交互认证后端列表（如 `pam`、`bsdauth`） |
| `NumberOfPasswordPrompts` | 密码重试次数上限（默认 `3`） |
| `BatchMode` | 禁用所有交互提示，适合脚本与自动化（默认 `no`） |
| `GSSAPIAuthentication` | 是否启用 GSSAPI/Kerberos 认证（默认 `no`） |
| `GSSAPIDelegateCredentials` | 是否向服务端委派 GSSAPI 凭证（默认 `no`） |
| `HostbasedAuthentication` | 是否启用基于主机的认证（默认 `no`） |
| `EnableSSHKeysign` | 全局配置中启用 `ssh-keysign` 辅助程序（默认 `no`） |

### 5. 主机验证、密码学与安全策略
| 指令 | 说明 |
| --- | --- |
| `StrictHostKeyChecking` | 主机公钥校验策略（`ask`/`accept-new`/`yes`/`no`） |
| `UserKnownHostsFile` | 用户级主机公钥库文件列表（或 `none`） |
| `GlobalKnownHostsFile` | 系统级主机公钥库文件列表 |
| `HostKeyAlias` | 查找/保存 `known_hosts` 与校验证书时使用的主机别名 |
| `HashKnownHosts` | 写入 `known_hosts` 时对主机名做哈希隐藏（默认 `no`） |
| `UpdateHostKeys` | 自动接收服务端主机密钥轮换通知（`yes`/`no`/`ask`） |
| `CheckHostIP` | 是否额外校验主机 IP（默认 `no`） |
| `NoHostAuthenticationForLocalhost` | 对回环地址跳过主机公钥校验（默认 `no`） |
| `NoHostAuthenticationForProxyCommand` | 使用 `ProxyCommand` 时跳过主机公钥校验（默认 `no`） |
| `KnownHostsCommand` | 动态查询主机公钥的外部命令 |
| `VerifyHostKeyDNS` | 使用 DNSSEC + SSHFP 记录校验主机指纹 |
| `RevokedHostKeys` | 已吊销主机公钥列表或 KRL 文件 |
| `KexAlgorithms` | 密钥交换算法偏好（OpenSSH 10.5 默认首选后量子 `mlkem768x25519-sha256`） |
| `Ciphers` | 对称加密算法列表及偏好 |
| `MACs` | 消息认证码算法列表及偏好 |
| `HostKeyAlgorithms` | 服务器主机密钥签名算法偏好 |
| `PubkeyAcceptedAlgorithms` | 用户公钥签名算法列表 |
| `CASignatureAlgorithms` | 允许 CA 签发主机证书使用的签名算法 |
| `HostbasedAcceptedAlgorithms` | 主机认证允许的签名算法 |
| `RequiredRSASize` | 允许的最小 RSA 密钥位数（默认 `1024`，只可调高） |
| `RekeyLimit` | 会话密钥重新协商的数据量与时间阈值 |
| `WarnWeakCrypto` | 是否警告弱加密或非后量子密钥交换（`yes`/`no-pq-kex`/`no`） |
| `ObscureKeystrokeTiming` | 混淆击键时间间隔防流量分析（默认 `yes` / 20ms） |
| `VisualHostKey` | 登录时显示主机指纹 ASCII 艺术图（默认 `no`） |
| `FingerprintHash` | 指纹哈希算法（默认 `sha256`，可选 `md5`） |
| `RefuseConnection` | 直接拒绝连接并输出自定义错误信息 |

### 6. 会话交互、环境、图形与日志
| 指令 | 说明 |
| --- | --- |
| `RequestTTY` | 是否分配伪终端（`auto`/`yes`/`force`/`no`） |
| `SessionType` | 会话类型（`default`/`subsystem`/`none`） |
| `RemoteCommand` | 连接后在远程执行的命令 |
| `LocalCommand` | 连接成功后在本地同步执行的命令 |
| `PermitLocalCommand` | 是否允许执行 `LocalCommand` 及 `!command`（默认 `no`） |
| `ForkAfterAuthentication` | 认证完成后切入后台运行（隐含 `StdinNull yes`） |
| `StdinNull` | 重定向标准输入自 `/dev/null`（默认 `no`） |
| `EscapeChar` | 会话转义字符（默认 `~`，或 `none` 禁用） |
| `EnableEscapeCommandline` | 启用 `~C` 交互命令行动态管理转发（默认 `no`） |
| `SendEnv` | 从本地环境透传给远端的变量名（支持通配符与 `-` 清除） |
| `SetEnv` | 直接指定 `NAME=VALUE` 传给远端（支持 Token 与环境变量） |
| `ForwardX11` | 是否启用 X11 图形转发（默认 `no`） |
| `ForwardX11Trusted` | 是否启用信任模式 X11 转发（默认 `no`） |
| `ForwardX11Timeout` | 非信任 X11 转发超时时间（默认 20 分钟） |
| `XAuthLocation` | `xauth` 程序完整路径 |
| `LogLevel` | 日志详细级别（`QUIET` ~ `DEBUG3`，默认 `INFO`） |
| `LogVerbose` | 按源码文件/函数/行号精确开启调试日志 |
| `SyslogFacility` | Syslog 日志设施（默认 `USER`） |
| `VersionAddendum` | 附加在客户端 SSH 协议 Banner 后的自定义文本 |
