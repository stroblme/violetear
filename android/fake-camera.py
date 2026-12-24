#!/usr/bin/env python3
"""A Sony camera's location link on the Android emulator's virtual radio, for trying the app without one.

It needs Google's bumble (`pip install bumble grpcio protobuf`) and an emulator that is running, whose
netsim it finds through `netsim.ini` or takes as `android-netsim:localhost:<grpc port>`.
That radio never tells Android that a device came into range, so this says it in its place, with the
id `dumpsys companiondevice` lists, `adb shell cmd companiondevice simulate-device-appeared <id>`.
It says what the phone does and takes these commands on its standard input.

  on | off | silent       switched on, off but still answering, or out of range
  pairing | closed        the Pairing screen, without which it takes no bond
  forget                  lose every bond, the phone keeping its half
  refuse <id> <status>    refuse a characteristic, as `refuse DD30 9F`, and `allow` to stop
  say <hex>               say something on DD01, as `say 03010200`
"""

import asyncio
import struct
import sys
import time

from bumble import att, core, gatt, hci
from bumble.device import Device, DeviceConfiguration
from bumble.pairing import PairingConfig, PairingDelegate
from bumble.profiles.gatt_service import GenericAttributeProfileService
from bumble.transport import open_transport

NAME = "ILCE-7CM2"
ADVERTISED = bytes.fromhex("03006500 5531 22BA00 2396AC 21F000")
VALUES = {
    0xDD01: b"", 0xDD11: b"", 0xDD21: bytes.fromhex("0610009C020000"), 0xDD30: b"\0", 0xDD31: b"\0",
    0xDD32: b"\1", 0xDD33: b"\1", 0xCC0A: b"2.00", 0xCC0B: NAME.encode(),
}
WRITABLE = (0xDD11, 0xDD30, 0xDD31)


def say(text):
    print(f"{time.strftime('%H:%M:%S')} {text}", flush=True)


def position(value):
    size, latitude, longitude = len(value), *struct.unpack_from(">ii", value, 11)
    at = "{:04}-{:02}-{:02} {:02}:{:02}:{:02}".format(*struct.unpack_from(">H5B", value, 19))
    zone = struct.unpack_from(">hh", value, 91) if size == 95 else None
    return f"{size} bytes, head {value[:11].hex(' ')}, {latitude / 1e7} {longitude / 1e7} at {at} UTC, zone {zone}"


class Delegate(PairingDelegate):
    def __init__(self, camera):
        super().__init__(PairingDelegate.DISPLAY_OUTPUT_AND_YES_NO_INPUT)
        self.camera = camera

    async def accept(self):
        say(f"the phone asks to pair, {'accepted' if self.camera.pairing else 'refused, no Pairing screen'}")
        return self.camera.pairing


class Camera:
    def __init__(self, device):
        self.device, self.on, self.pairing, self.refused = device, True, False, {}
        self.values = dict(VALUES)
        device.pairing_config_factory = lambda _: PairingConfig(
            delegate=Delegate(self), identity_address_type=PairingConfig.AddressType.PUBLIC
        )
        device.on("connection", self.connected)
        self.offer()

    def offer(self):
        """The services of the state it is in, the location's only while it is on."""
        server = self.device.gatt_server
        server.attributes.clear(), server.attributes_by_handle.clear(), server.services.clear()
        self.device.add_default_services(add_gatt_service=False)
        # Without a hash of its services, so that a phone hears of a change from Service Changed alone.
        self.device.gatt_service = GenericAttributeProfileService(database_hash_enabled=False)
        self.device.add_service(self.device.gatt_service)
        for service, ids in ((0xCC, (0xCC0A, 0xCC0B)), (0xDD, (0xDD01, 0xDD11, 0xDD21, 0xDD30, 0xDD31, 0xDD32, 0xDD33))):
            if service == 0xDD and not self.on:
                continue
            uuid = f"8000{service:02X}00-{service:02X}00-FFFF-FFFF-FFFFFFFFFFFF"
            self.device.add_service(gatt.Service(uuid, [self.characteristic(i) for i in ids]))

    def characteristic(self, id):
        kind, may = gatt.Characteristic.Properties, gatt.Characteristic.Permissions
        properties = kind.NOTIFY if id == 0xDD01 else kind.WRITE if id == 0xDD11 else kind.READ | (kind.WRITE if id in WRITABLE else 0)
        made = gatt.Characteristic(
            f"{id:04X}", properties, may.READ_REQUIRES_ENCRYPTION | may.WRITE_REQUIRES_ENCRYPTION | may.READABLE | may.WRITEABLE,
            gatt.CharacteristicValue(read=lambda _: self.read(id), write=lambda _, value: self.write(id, value)),
        )
        if id == 0xDD01:
            self.status = made
        return made

    def check(self, id, what):
        if id in self.refused:
            say(f"{what} {id:04X}, refused {self.refused[id]:#04x}")
            raise att.ATT_Error(self.refused[id])

    def read(self, id):
        self.check(id, "read")
        say(f"read {id:04X}, {self.values[id].hex(' ')}")
        return self.values[id]

    def write(self, id, value):
        self.check(id, "write")
        say(f"write {id:04X}, {position(value) if id == 0xDD11 else value.hex(' ')}")
        self.values[id] = value

    def connected(self, connection):
        say(f"connected to {connection.peer_address}")
        connection.on("disconnection", lambda reason: say(f"disconnected, reason {reason:#04x}"))
        connection.on("connection_encryption_change", lambda: say(f"encrypted {bool(connection.encryption)}"))
        connection.on("pairing", lambda _: say("paired"))
        connection.on("pairing_failure", lambda reason: say(f"pairing failed, {reason}"))
        asyncio.ensure_future(self.advertise())

    async def advertise(self):
        """It goes on advertising while a phone is connected, as the camera does."""
        data = core.AdvertisingData([
            (core.AdvertisingData.FLAGS, b"\6"),
            (core.AdvertisingData.MANUFACTURER_SPECIFIC_DATA, struct.pack("<H", 0x012D) + ADVERTISED),
        ])
        await self.device.start_advertising(
            own_address_type=hci.OwnAddressType.PUBLIC, advertising_data=bytes(data), advertising_interval_min=1000, advertising_interval_max=1000,
            scan_response_data=bytes(core.AdvertisingData([(core.AdvertisingData.COMPLETE_LOCAL_NAME, NAME.encode())])),
        )

    async def drop(self):
        for connection in list(self.device.connections.values()):
            await connection.disconnect()

    async def do(self, command, *args):
        if command == "on":
            self.on = True
            self.offer()
            changed = self.device.gatt_service.service_changed_characteristic
            for connection in list(self.device.connections.values()):
                await self.device.indicate_subscriber(connection, changed, bytes.fromhex("0100FFFF"), force=True)
            await self.advertise()
        elif command == "off":
            # A camera forgets a lock as it is switched off, and ends the link.
            await self.drop()
            self.on, self.values = False, dict(VALUES)
            self.offer()
        elif command == "silent":
            await self.device.stop_advertising()
            await self.drop()
            await self.device.stop_advertising()
        elif command in ("pairing", "closed"):
            self.pairing = command == "pairing"
        elif command == "forget":
            await self.device.keystore.delete_all()
            await self.drop()
        elif command == "refuse":
            self.refused[int(args[0], 16)] = int(args[1], 16)
        elif command == "allow":
            self.refused.clear()
        elif command == "say":
            await self.device.notify_subscribers(self.status, bytes.fromhex(args[0]))
        else:
            raise ValueError("no such command")
        say(f"done, {command}")


async def main():
    async with await open_transport(sys.argv[1] if len(sys.argv) > 1 else "android-netsim") as radio:
        configuration = DeviceConfiguration(name=NAME, address=hci.Address("F0:F1:F2:F3:F4:F5"))
        device = Device.from_config_with_hci(configuration, radio.source, radio.sink)
        camera = Camera(device)
        await device.power_on()
        await camera.advertise()
        say(f"on as {device.public_address}")
        lines = asyncio.StreamReader()
        await asyncio.get_running_loop().connect_read_pipe(lambda: asyncio.StreamReaderProtocol(lines), sys.stdin)
        while line := await lines.readline():
            if words := line.decode().split():
                try:
                    await camera.do(*words)
                except Exception as error:
                    say(f"{' '.join(words)} failed, {error!r}")


asyncio.run(main())
